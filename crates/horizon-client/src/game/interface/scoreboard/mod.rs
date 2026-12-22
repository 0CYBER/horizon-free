//! The scoreboard in the running game: saved data, criteria that follow the
//! player (health, food, xp, deaths, kills, statistics), score holders for
//! entities, the selector options `scores=`, `team=` and `tag=`, the
//! commands' [`Env`] and the sidebar.
use super::{Game, chat::PLAYER_NAME, commands::Target};
use horizon_client::actions::Action;
use horizon_client::{
    command::{
        Context,
        args::{IntRange, Selector},
    },
    hud::HudBatch,
    hud_layout, hud_overlays,
    lan::{guest::Guest, playerdata::ints_uuid},
    save::{self, uuid_from_text, uuid_text},
    scoreboard::{self as sb, Comp, Scoreboard, literal},
    scoreboard_cmd::{self, Env, Holder},
    tab_list::TabPlayer,
    text::Text,
};
use horizon_core::nbt::Tag;
use horizon_protocol::packets::play::Clientbound;
use std::collections::HashSet;

#[cfg(test)]
mod tab_latency_tests;

/// What `ServerPlayer` last recorded for the criteria that follow the player.
#[derive(Default)]
pub(super) struct Recorded {
    /// `lastRecordedHealthAndAbsorption` (compared as a float).
    health_and_absorption: Option<f32>,
    food: Option<i32>,
    air: Option<i32>,
    armor: Option<i32>,
    xp: Option<i32>,
    level: Option<i32>,
}
impl Recorded {
    /// The food, air, armor, xp and level criteria whose value differs from the last
    /// recorded one, recorded as they are returned (`ServerPlayer.doTick`).
    fn changed_scores(
        &mut self,
        food: i32,
        air: i32,
        armor: i32,
        xp: i32,
        level: i32,
    ) -> Vec<(&'static str, i32)> {
        let mut out = Vec::new();
        for (criteria, last, value) in [
            (sb::CRITERIA_FOOD, &mut self.food, food),
            (sb::CRITERIA_AIR, &mut self.air, air),
            (sb::CRITERIA_ARMOR, &mut self.armor, armor),
            (sb::CRITERIA_XP, &mut self.xp, xp),
            (sb::CRITERIA_LEVEL, &mut self.level, level),
        ] {
            if *last != Some(value) {
                *last = Some(value);
                out.push((criteria, value));
            }
        }
        out
    }
}
#[derive(Default)]
struct EntityHolderCache {
    /// The score holders followed by the team members from the last lookup.
    /// Keeping the names makes direct edits to the public scoreboard fields visible.
    names: Vec<String>,
    uuids: HashSet<[i32; 4]>,
}

impl EntityHolderCache {
    fn uuids(&mut self, board: &Scoreboard) -> &HashSet<[i32; 4]> {
        let current = board
            .scores
            .keys()
            .map(String::as_str)
            .chain(board.team_members());
        if self
            .names
            .iter()
            .map(String::as_str)
            .eq(current)
        {
            return &self.uuids;
        }

        self.names = board
            .scores
            .keys()
            .cloned()
            .chain(board.team_members().map(str::to_owned))
            .collect();
        self.uuids = self
            .names
            .iter()
            .filter(|holder| holder.len() == 36)
            .filter_map(|holder| uuid_from_text(holder))
            .collect();
        &self.uuids
    }
}

#[derive(Default)]
pub(super) struct ScoreState {
    pub board: Scoreboard,
    /// `/data ... storage`.
    pub storage: horizon_client::command_storage::CommandStorage,
    pub stopwatches: horizon_client::stopwatches::Stopwatches,
    loaded: bool,
    recorded: Recorded,
    entity_holders: EntityHolderCache,
}

impl ScoreState {
    pub(in crate::game) fn entity_holder_uuids(&mut self) -> &HashSet<[i32; 4]> {
        self.entity_holders.uuids(&self.board)
    }
}

fn in_range(v: i32, (lo, hi): IntRange) -> bool {
    lo.is_none_or(|l| v >= l) && hi.is_none_or(|h| v <= h)
}

/// `TamableAnimal.getTeam`: a pet's own team, else, when it is tamed, its root
/// owner's, else none. An untamed pet has no owner to take one from.
fn pet_team<'a>(board: &'a Scoreboard, own: &str, owner: Option<&str>) -> Option<&'a sb::Team> {
    board
        .players_team(own)
        .or_else(|| board.players_team(owner?))
}
/// A tamed pet's owner (`TamableAnimal.getOwnerReference` while `isTame`).
fn tame_owner(m: &horizon_client::mobs::Mob) -> Option<[i32; 4]> {
    m.extra.tame.then_some(m.extra.owner).flatten()
}
/// `OwnableEntity.getRootOwner`: the owner, or that owner's own root owner
/// while it is a tamed pet itself, following owners until one is no tamed
/// pet. `pet_owner` is the owner of the tamed pet with a UUID, if it has
/// one. Vanilla walks with a seen-set of UUIDs and answers no owner when the
/// walk revisits one (only `/data` can make such a loop).
fn root_owner(
    owner: [i32; 4],
    pet_owner: impl Fn([i32; 4]) -> Option<[i32; 4]>,
) -> Option<[i32; 4]> {
    let mut seen = HashSet::from([owner]);
    let mut owner = owner;
    loop {
        match pet_owner(owner) {
            Some(next) if seen.insert(next) => owner = next,
            Some(_) => return None,
            None => return Some(owner),
        }
    }
}

impl Game<'_> {
    fn scoreboard_path(&self) -> std::path::PathBuf {
        self.world_root.join("data/minecraft/scoreboard.dat")
    }
    /// `ServerLevel.getWorldBorder`'s file: each dimension's own
    /// `data/minecraft/world_border.dat`.
    fn border_path(&self, dim: super::Dim) -> std::path::PathBuf {
        save::dimension_dir(&self.world_root, dim.id()).join("data/minecraft/world_border.dat")
    }
    /// The border `dim`'s level saved. The Overworld also reads the root file older Horizon
    /// builds wrote for their one shared border; the other levels start from the default.
    pub(super) fn load_border(&self, dim: super::Dim) -> horizon_client::worldborder::WorldBorder {
        let mut root = save::read_saved_dat(&self.border_path(dim));
        if root.is_none() && dim == super::Dim::Overworld {
            root = save::read_saved_dat(&self.world_root.join("data/minecraft/world_border.dat"));
        }
        let border = root
            .as_ref()
            .and_then(|root| root.get("data"))
            .map(horizon_client::worldborder::WorldBorder::unpack)
            .unwrap_or_default();
        self.levels.limit_border(border)
    }
    /// Save the border of the level in place (`SavedData`, one per level). `WorldBorder`'s
    /// listeners `setDirty` on every change, a change back to the default included, so a level
    /// with a saved border writes it again whatever it holds; a default border with no file yet
    /// writes nothing, as vanilla's new, clean `WorldBorder` does.
    pub(super) fn save_border(&self) {
        if !self.score.loaded || self.remote.is_some() {
            return;
        }
        let path = self.border_path(self.dim);
        // The Overworld also loads the root file older builds wrote: a reset must replace it.
        let saved = path.exists()
            || (self.dim == super::Dim::Overworld
                && self
                    .world_root
                    .join("data/minecraft/world_border.dat")
                    .exists());
        // Not `!= WorldBorder::default()`: that counts `max-world-size`, which is never saved.
        if (saved || !self.border.is_default_when_saved())
            && let Err(e) = save::write_dat(
                &path,
                Tag::compound([
                    ("data", self.border.pack()),
                    ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ]),
            )
        {
            log::warn!("the world border of {} was not written: {e}", self.dim.id());
        }
    }
    /// `ScoreboardSaveData` read from `data/minecraft/scoreboard.dat`.
    pub(super) fn load_scoreboard(&mut self) {
        if self.score.loaded || self.remote.is_some() {
            return;
        }
        self.score.loaded = true;
        if let Some(root) = save::read_saved_dat(&self.scoreboard_path())
            && let Some(data) = root.get("data")
        {
            self.score.board = Scoreboard::unpack(data);
        }
        self.score.storage =
            horizon_client::command_storage::CommandStorage::load(&self.world_root);
        self.score.stopwatches = horizon_client::stopwatches::Stopwatches::load(&self.world_root);
        self.sync_score_registries();
    }
    /// A region game's board and storage are the server's as lent; from its next tick on it reads the global
    /// tick's snapshot of them (global_scores.rs).
    pub(super) fn lend_scoreboard_from(&mut self, from: &Game<'_>) {
        if from.score.loaded {
            self.adopt_shared_scores(Some(&from.score.board), Some(&from.score.storage));
        } else {
            self.load_scoreboard();
        }
        self.regions.scores.forget_snapshot();
    }
    /// The board and storage a region reads: the global tick's (with this region's own changes the snapshot does
    /// not hold yet, which the caller applies after). Never read from disk afterwards.
    pub(super) fn adopt_shared_scores(
        &mut self,
        board: Option<&Scoreboard>,
        storage: Option<&horizon_client::command_storage::CommandStorage>,
    ) {
        self.score.loaded = true;
        if let Some(b) = board
            && self.score.board != *b
        {
            self.score.board.clone_from(b);
            self.sync_hub_teams();
        }
        if let Some(s) = storage
            && !self.score.storage.same_contents(s)
        {
            self.score.storage.clone_from(s);
        }
    }
    /// The teams this game's players' names are shown with (chat, the tab list, death messages): the board's.
    /// The server's game sets them as it sends the board ([`Game::lan_sync_scoreboard`]); a region, when its copy
    /// of the board changes.
    pub(super) fn sync_hub_teams(&mut self) {
        if let Some(host) = self.lan.as_mut()
            && host.hub.teams != self.score.board.teams
        {
            host.hub.teams.clone_from(&self.score.board.teams);
        }
    }
    /// What region game `w` changed of the board, the storage and the boss bars and the global tick has not taken
    /// in yet is the server's now: its region comes home.
    pub(super) fn merge_region_scores(&mut self, w: &mut Game<'_>) {
        w.send_score_changes();
        self.take_in_score_changes();
    }
    pub(super) fn save_scoreboard(&mut self) {
        if !self.score.loaded || self.remote.is_some() {
            return;
        }
        self.score.storage.save(&self.world_root);
        self.score.stopwatches.save(&self.world_root);
        // The border is saved with its level (`save_level`).
        let path = self.scoreboard_path();
        let board = &self.score.board;
        if board == &Scoreboard::default() && !path.exists() {
            return;
        }
        if let Err(e) = save::write_dat(
            &path,
            Tag::compound([
                ("data", board.pack()),
                ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
            ]),
        ) {
            log::warn!("the scoreboard was not written: {e}");
        }
    }
    /// The names commands complete: objectives, teams and tracked holders.
    pub(super) fn sync_score_registries(&mut self) {
        let board = &self.score.board;
        let reg = &mut self.ui.registries;
        reg.objectives = board.objectives.iter().map(|o| o.name.clone()).collect();
        // Trigger objectives: the locks `/trigger` and `scoreboard players enable` complete from.
        reg.trigger_scores.clear();
        for o in board.objectives.iter().filter(|o| o.criteria == "trigger") {
            let locks = board
                .scores
                .iter()
                .filter_map(|(holder, s)| s.get(&o.name).map(|s| (holder.clone(), s.locked)))
                .collect();
            reg.trigger_scores.insert(o.name.clone(), locks);
        }
        reg.trigger_objectives = reg
            .trigger_scores
            .iter()
            .filter(|(_, locks)| locks.get(PLAYER_NAME) == Some(&false))
            .map(|(o, _)| o.clone())
            .collect();
        reg.teams = board.teams_streamed().iter().map(|t| t.name.clone()).collect();
        reg.tracked = board.tracked();
        reg.storages = self.score.storage.keys();
        reg.stopwatches = self.score.stopwatches.ids();
    }

    // ---- score holders ---------------------------------------------------

    /// `ScoreHolder.getScoreboardName`: the player's name, an entity's UUID.
    pub(in crate::game) fn holder_name(&mut self, t: Target) -> Option<String> {
        match t {
            Target::Player => Some(self.acting_player_name().to_owned()),
            Target::Guest(conn) => self.command_guest(conn).map(|g| g.name.clone()),
            Target::Mob(id)
            | Target::Item(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Falling(id)
            | Target::Rocket(id)
            | Target::Trident(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Cloud(id)
            | Target::General(id)
            | Target::Hook(id) => Some(uuid_text(self.uuid_for(id))),
            // It keeps its UUID with itself.
            Target::Spawner(id) => self
                .ominous_spawners
                .iter()
                .find(|s| s.id == id)
                .map(|s| uuid_text(s.uuid)),
            // An orb's registered identity, as its saved UUID reads.
            Target::Orb(id) => Some(uuid_text(self.uuid_for(id))),
            // Projectiles have no UUID here.
            Target::Projectile(_) | Target::DragonPart(_) => None,
            Target::Knot(id) => self.persist.uuids.get(&id).map(|&u| uuid_text(u)),
        }
    }
    pub(in crate::game) fn holder_for(&mut self, t: Target) -> Option<Holder> {
        let name = self.holder_name(t)?;
        let shown = feedback_name(self.target_name(t), &name);
        Some(Holder {
            display: Some(literal(&shown.plain())),
            text: shown,
            name,
        })
    }
    /// The entity with the given scoreboard name.
    fn target_of_holder(&self, name: &str) -> Option<Target> {
        // `PlayerList.getPlayerByName` (any case); a mod's nicknames are not scoreboard names.
        if self.player.is_some() && name.eq_ignore_ascii_case(self.acting_player_name()) {
            return Some(Target::Player);
        }
        if let Some(g) = self
            .command_players()
            .find(|g| g.name.eq_ignore_ascii_case(name))
        {
            return Some(Target::Guest(g.conn));
        }
        let uuid = uuid_from_text(name).filter(|_| name.len() == 36)?;
        self.target_with_uuid(uuid)
    }
    /// The saved compound an entity's components and command tags are read
    /// from (`Entity.saveWithoutId`); `None` without one.
    fn saved_entity(&self, t: Target) -> Option<&Tag> {
        match t {
            Target::Mob(id)
            | Target::Item(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Orb(id)
            | Target::Projectile(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Rocket(id)
            | Target::General(id)
            | Target::Trident(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Cloud(id)
            | Target::Hook(id) => self.persist.raw.get(&id),
            Target::DragonPart(_) => None,
            Target::Player => self.level.player_extra.as_ref(),
            // A server's player: the saved compound the guest's file is written from.
            Target::Guest(conn) => self.command_guest(conn).and_then(|g| g.saved.as_ref()),
            Target::Spawner(id) => self
                .ominous_spawners
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.raw.as_deref()),
            Target::Falling(id) => self
                .falling
                .iter()
                .find(|f| f.id == id)
                .and_then(|f| f.saved.as_ref().map(|s| &s.1)),
            // A natural knot keeps no saved compound.
            Target::Knot(_) => None,
        }
    }
    /// `Entity.getTags` (the `Tags` list of the saved entity).
    pub(super) fn tags_of(&self, t: Target) -> Vec<String> {
        let raw = self.saved_entity(t);
        match raw.and_then(|r| r.get("Tags")) {
            Some(Tag::List(l)) => l
                .iter()
                .filter_map(|t| match t {
                    Tag::String(s) => Some(s.to_string_lossy()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    /// `Entity.get(CUSTOM_DATA)`: the `data` compound of the saved entity.
    /// An entity with no saved compound, or no `data` key, still has the empty
    /// component (`CustomData.EMPTY`), so that is what it answers.
    pub(in crate::game) fn custom_data_of(&self, t: Target) -> Option<Tag> {
        let data = self.saved_entity(t).and_then(|raw| match raw.get("data") {
            Some(Tag::Compound(data)) => Some(data.clone()),
            _ => None,
        });
        Some(Tag::Compound(data.unwrap_or_default()))
    }
    /// The selector options that need the scoreboard or entity data: which
    /// of `candidates` pass `scores=`, `team=` and `tag=`.
    pub(super) fn selector_extra_filter(
        &mut self,
        candidates: &[Target],
        s: &Selector,
    ) -> HashSet<Target> {
        let mut pass = HashSet::new();
        let needs_holder = !s.scores.is_empty() || !s.teams.is_empty();
        for &t in candidates {
            let mut ok = true;
            if needs_holder {
                let holder = self.holder_name(t);
                for (objective, range) in &s.scores {
                    let value = holder
                        .as_deref()
                        .and_then(|h| self.score.board.score(h, objective))
                        .map(|score| score.value);
                    if !value.is_some_and(|v| in_range(v, *range)) {
                        ok = false;
                    }
                }
                // TamableAnimal.getTeam: a tamed pet with no team of its own
                // answers with its root owner's.
                let team = match t {
                    Target::Mob(id) => self.mob_team(id).map(|t| t.name.clone()),
                    _ => holder
                        .as_deref()
                        .and_then(|h| self.score.board.players_team(h))
                        .map(|t| t.name.clone()),
                };
                for (want, negated) in &s.teams {
                    let matches = match &team {
                        Some(name) => name == want,
                        None => want.is_empty(),
                    };
                    if matches == *negated {
                        ok = false;
                    }
                }
            }
            if !s.tags.is_empty() {
                let tags = self.tags_of(t);
                for (tag, negated) in &s.tags {
                    let has = if tag.is_empty() {
                        // EntitySelectorOptions' empty-name predicate (lambda$bootStrap$43).
                        tags.is_empty()
                    } else {
                        tags.contains(tag)
                    };
                    if has == *negated {
                        ok = false;
                    }
                }
            }
            if ok && !s.nbt.is_empty() {
                // NbtPredicate: the entity's saved data contains the pattern.
                let data = self.command_target_nbt(t);
                for (pattern, negated) in &s.nbt {
                    let matches = match (&data, horizon_core::nbt::parse_snbt(pattern)) {
                        (Some(d), Ok((p, _))) => horizon_client::nbt_path::compare_nbt(&p, Some(d)),
                        _ => false,
                    };
                    if matches == *negated {
                        ok = false;
                    }
                }
            }
            if ok && !s.predicates.is_empty() {
                // `EntitySelectorOptions`' `predicate` option: the datapack
                // predicate with the entity as `this` and the entity's
                // position as origin. A player's `PlayerPredicate` reads that
                // player's food, level, stats, recipes and advancements, as
                // `/execute if predicate` does: fill what the predicates ask.
                let asked = (s.predicates.iter())
                    .filter_map(|(id, _)| self.fns.store.predicates.get(id))
                    .fold(
                        horizon_client::advancements::FactsAsked::default(),
                        |all, json| all.or(horizon_client::advancements::facts_asked_in(json)),
                    );
                let view = self.entity_view_asking(t, asked);
                let origin = self.target_position(t).unwrap_or_default();
                for (id, negated) in &s.predicates {
                    // EntitySelectorOptions rejects a missing registry entry
                    // before applying the predicate's negation.
                    let Some(json) = self.fns.store.predicates.get(id) else {
                        ok = false;
                        break;
                    };
                    let matches = self.conditions_hold(json, Some(&view), origin);
                    if matches == *negated {
                        ok = false;
                    }
                }
            }
            if ok && !s.advancements.is_empty() {
                ok = self.advancements_match(t, &s.advancements);
            }
            if ok {
                pass.insert(t);
            }
        }
        pass
    }

    /// `advancements=` of a selector, against the selected player's progress.
    fn advancements_match(
        &self,
        target: Target,
        wanted: &[(String, horizon_client::command::args::AdvCondition)],
    ) -> bool {
        use horizon_client::command::args::AdvCondition;
        let progress = match target {
            Target::Player => &self.adv.progress,
            Target::Guest(conn) => match self.command_guest(conn) {
                Some(guest) => &guest.advancements,
                None => return false,
            },
            _ => return false,
        };
        wanted.iter().all(|(id, cond)| {
            let Some(a) = self.adv.tree.get(id) else {
                return false;
            };
            match cond {
                AdvCondition::Done(want) => progress.done(a) == *want,
                AdvCondition::Criteria(list) => list.iter().all(|(c, want)| {
                    a.criteria.iter().any(|criterion| criterion.name == *c)
                        && progress.has(id, c) == *want
                }),
            }
        })
    }

    // ---- criteria ----------------------------------------------------------

    /// `ServerStatsCounter.setValue`'s scoreboard side: the objectives of
    /// each changed statistic's criteria follow it for the player `name`.
    pub(super) fn stat_criteria_changed(
        &mut self,
        name: &str,
        events: Vec<(String, String, Option<i32>)>,
    ) {
        let board = &mut self.score.board;
        if board.objectives.is_empty() {
            return;
        }
        for (ty, key, amount) in events {
            let criteria = sb::stat_criteria(&ty, &key);
            if board.has_objectives_for(&criteria) {
                board.for_all_objectives(&criteria, name, |v| {
                    amount.map_or(0, |n| v.wrapping_add(n))
                });
            }
        }
    }
    /// `ServerScoreboard`'s packets: each placed player's client is sent
    /// what changed on the board since it was last sent it (all of it on
    /// joining), lan/scoreboard.rs.
    pub(super) fn lan_sync_scoreboard(&mut self) {
        // The region has a snapshot; the server sends scoreboard updates.
        if self.regions.worker {
            return;
        }
        if self.lan.as_ref().is_none_or(|host| {
            host.hub.guests.iter().all(|g| !g.placed) && !host.hub.has_roster_others()
        }) {
            return;
        }
        self.load_scoreboard();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.teams.clone_from(&self.score.board.teams);
        let view = horizon_client::lan::scoreboard::View::of(&self.score.board);
        host.hub.sync_scoreboard_others(&view);
        host.hub.guests.update_where(
            // The rows the closure below would leave as they are are not edited.
            |g| g.placed && (!g.scoreboard_synced || g.scoreboard != view),
            |g| {
                if !g.placed {
                    return;
                }
                let packets = if !g.scoreboard_synced {
                    g.scoreboard_synced = true;
                    view.initial_packets()
                } else if g.scoreboard != view {
                    g.scoreboard.changes(&view)
                } else {
                    return;
                };
                if g.sent_sidebar_claims_slot
                    && packets.iter().any(
                        |packet| matches!(packet, Clientbound::SetDisplayObjective(d) if d.slot == 1),
                    )
                {
                    g.sent_sidebar_claims_slot = false;
                }
                if !packets.is_empty() {
                    g.send_all(&packets);
                }
                g.scoreboard = view.clone();
            },
        );
    }
    /// `ServerPlayer.doTick` score updates and the statistic criteria.
    pub(super) fn tick_scoreboard(&mut self) {
        self.load_scoreboard();
        let events = std::mem::take(&mut self.stats.events);
        self.stat_criteria_changed(PLAYER_NAME, events);
        let mut rec = std::mem::take(&mut self.score.recorded);
        self.record_player_scores(&mut rec);
        self.score.recorded = rec;
        if self.ticks.is_multiple_of(20) {
            self.sync_score_registries();
        }
    }
    /// `ServerPlayer.doTick`'s `updateScoreForCriteria` calls for the acting
    /// player (the host's own, or a guest swapped in): the health, food, air,
    /// armor, experience and level objectives follow what changed since `rec`.
    pub(super) fn record_player_scores(&mut self, rec: &mut Recorded) {
        self.load_scoreboard();
        if self.score.board.objectives.is_empty() {
            return;
        }
        let display = self.player_display_comp();
        let name = self.acting_player_name().to_owned();
        let Some(p) = self.player.as_mut() else {
            return;
        };
        let health_and_absorption = p.health.health() + p.health.absorption();
        let food = p.health.food.food;
        let air = p.air;
        // getArmorValue: the armor attribute rounded down.
        let armor = p
            .attribute("minecraft:armor")
            .or_else(|_| p.attribute("armor"))
            .unwrap_or(0.0)
            .floor() as i32;
        let board = &mut self.score.board;
        if rec.health_and_absorption != Some(health_and_absorption) {
            rec.health_and_absorption = Some(health_and_absorption);
            let value = health_and_absorption.ceil() as i32;
            board.for_all_objectives_with(sb::CRITERIA_HEALTH, &name, Some(&display), |_| value);
        }
        let (xp, level) = (self.experience.total, self.experience.level);
        for (criteria, value) in rec.changed_scores(food, air, armor, xp, level) {
            board.for_all_objectives_with(criteria, &name, Some(&display), |_| value);
        }
    }
    /// `ServerPlayer.die`: the acting player's `deathCount` objectives go up by one.
    pub(super) fn score_player_died(&mut self) {
        let display = self.player_display_comp();
        let me = self.acting_player_name().to_owned();
        self.score.board.for_all_objectives_with(
            sb::CRITERIA_DEATH_COUNT,
            &me,
            Some(&display),
            |v| v.wrapping_add(1),
        );
    }
    /// `ServerPlayer.awardKillScore`: total kills, the player kills and the
    /// team kill counts, for the victim `victim`.
    pub(super) fn score_player_killed(&mut self, victim: Target) {
        let name = self.holder_name(victim);
        self.score_player_killed_named(name, matches!(victim, Target::Player | Target::Guest(_)));
    }
    /// [`score_player_killed`](Self::score_player_killed) with the victim's
    /// scoreboard name at hand: a guest's record is out of `self.lan` during
    /// its turn (`ServerPlayer.die` runs there).
    pub(super) fn score_player_killed_named(&mut self, victim_name: Option<String>, player: bool) {
        let display = self.player_display_comp();
        let me = self.acting_player_name().to_owned();
        let board = &mut self.score.board;
        let inc = |v: i32| v.wrapping_add(1);
        board.for_all_objectives_with(sb::CRITERIA_TOTAL_KILLS, &me, Some(&display), inc);
        if player {
            board.for_all_objectives_with(sb::CRITERIA_PLAYER_KILLS, &me, Some(&display), inc);
        }
        let color_of =
            |board: &Scoreboard, name: &str| board.players_team(name).and_then(|t| t.color.clone());
        if let Some(victim_name) = victim_name {
            if let Some(color) = color_of(board, &victim_name) {
                let criteria = format!("teamkill.{color}");
                board.for_all_objectives_with(&criteria, &me, Some(&display), inc);
            }
            if let Some(color) = color_of(board, &me) {
                let criteria = format!("killedByTeam.{color}");
                board.for_all_objectives(&criteria, &victim_name, inc);
            }
        }
    }

    // ---- teams in gameplay -----------------------------------------------------

    /// `Entity.getScoreboardName`: another player's profile name
    /// (`Player.getScoreboardName`), any other entity's UUID.
    fn scoreboard_name(&self, id: u32, uuid: [i32; 4]) -> String {
        self.remote_player_name(id)
            .map_or_else(|| uuid_text(uuid), str::to_owned)
    }
    /// `TamableAnimal.getTeam` of a mob or another player: its own team, else,
    /// when it is a tamed pet, its root owner's.
    pub(super) fn mob_team(&self, id: u32) -> Option<&sb::Team> {
        if self.score.board.teams.is_empty() {
            return None;
        }
        // The mob is looked up only when its own name has no team: the
        // owner's team is the fallback.
        self.team_with_owner(id, || {
            self.mobs.iter().find(|m| m.id == id).and_then(tame_owner)
        })
    }
    /// [`mob_team`](Self::mob_team) of a mob at hand, without looking it up.
    pub(super) fn mob_team_of(&self, m: &horizon_client::mobs::Mob) -> Option<&sb::Team> {
        if self.score.board.teams.is_empty() {
            return None;
        }
        self.team_with_owner(m.id, || tame_owner(m))
    }
    /// `mob_team_of` while the mob tick has lent its mobs out of `Game`.
    /// The active mob and the disjoint live loan replace `self.mobs` for
    /// resolving a tame owner's UUID; other live entities still use Game.
    pub(super) fn mob_team_scoped(
        &self,
        m: &horizon_client::mobs::Mob,
        actor: &horizon_client::mobs::Mob,
        world: &horizon_client::mobs::MobWorld<'_>,
    ) -> Option<&sb::Team> {
        if self.score.board.teams.is_empty() {
            return None;
        }
        let own_uuid = *self.persist.uuids.get(&m.id)?;
        let own = self.scoreboard_name(m.id, own_uuid);
        if let Some(team) = self.score.board.players_team(&own) {
            return Some(team);
        }
        let owner = tame_owner(m)?;
        let loaned = |uuid: [i32; 4]| {
            self.persist
                .uuids
                .iter()
                .filter(|(_, found)| **found == uuid)
                .find_map(|(&id, _)| {
                    if id == actor.id {
                        (!actor.removed).then_some(actor)
                    } else {
                        world
                            .live_mobs
                            .and_then(|mobs| mobs.find(id))
                            .filter(|mob| !mob.removed)
                    }
                })
        };
        let root = root_owner(owner, |uuid| {
            if let Some(mob) = loaned(uuid) {
                return tame_owner(mob);
            }
            let Target::Mob(id) = self.target_by_uuid(ints_uuid(uuid))? else {
                return None;
            };
            self.mobs
                .iter()
                .find(|mob| mob.id == id)
                .and_then(tame_owner)
        })?;
        let owner_name = if let Some(mob) = loaned(root) {
            self.scoreboard_name(mob.id, root)
        } else {
            match self.target_by_uuid(ints_uuid(root))? {
                Target::Player => self.acting_player_name().to_owned(),
                Target::Guest(conn) => self.command_guest(conn)?.name.clone(),
                Target::Mob(id) => self.scoreboard_name(id, root),
                _ => uuid_text(root),
            }
        };
        pet_team(&self.score.board, &own, Some(&owner_name))
    }
    /// A mob's own team, else its tamed owner's (`owner` is asked only then).
    pub(super) fn team_with_owner(
        &self,
        id: u32,
        owner: impl FnOnce() -> Option<[i32; 4]>,
    ) -> Option<&sb::Team> {
        let uuid = *self.persist.uuids.get(&id)?;
        let own = self.scoreboard_name(id, uuid);
        if let Some(team) = self.score.board.players_team(&own) {
            return Some(team);
        }
        let owner = owner().and_then(|o| self.root_owner_name(o));
        pet_team(&self.score.board, &own, owner.as_deref())
    }
    /// `TamableAnimal.getRootOwner().getScoreboardName`: a pet's owner, through
    /// owners that are tamed pets themselves.
    fn root_owner_name(&self, owner: [i32; 4]) -> Option<String> {
        let pet_owner = |uuid: [i32; 4]| {
            let Target::Mob(pet) = self.target_by_uuid(ints_uuid(uuid))? else {
                return None;
            };
            self.mobs
                .iter()
                .find(|m| m.id == pet && m.extra.tame)?
                .extra
                .owner
        };
        let root = root_owner(owner, pet_owner)?;
        Some(match self.target_by_uuid(ints_uuid(root))? {
            Target::Player => self.acting_player_name().to_owned(),
            Target::Guest(conn) => self.command_guest(conn)?.name.clone(),
            Target::Mob(id) => self.scoreboard_name(id, root),
            _ => uuid_text(root),
        })
    }
    pub(super) fn player_team(&self) -> Option<&sb::Team> {
        self.score.board.players_team(self.acting_player_name())
    }
    /// The teams of the player and of the mobs on one (empty without teams).
    pub(super) fn mob_teams(&self) -> horizon_client::mobs::Teams<'_> {
        if self.score.board.teams.is_empty() {
            return Default::default();
        }
        // No holder is on a team: no mob is, and neither is a pet's owner, so the pass below, which
        // formats the scoreboard name of every entity of the level every tick, finds nothing.
        if self.score.board.team_members().next().is_none() {
            return horizon_client::mobs::Teams {
                player: self.player_team(),
                mobs: Default::default(),
            };
        }
        // One pass over the mobs, not one per mob.
        // Keyed by ids and names: the fast hasher (these sets were the server's SipHash hot spot).
        let tame_owners: horizon_client::fast_hash::FxHashMap<u32, [i32; 4]> = self
            .mobs
            .iter()
            .filter_map(|m| Some((m.id, tame_owner(m)?)))
            .collect();
        // A mob is on a team through its own name (a holder of the team) or, tamed, through its
        // owner's. Its name is its UUID's text (or a remote player's name), so the holders that
        // are such texts are read once, and an entity none of them names, with no tame owner,
        // has no team: the answer `team_with_owner` gives, without formatting its name.
        let members: Vec<&str> = self.score.board.team_members().collect();
        let uuids: horizon_client::fast_hash::FxHashSet<[i32; 4]> = members
            .iter()
            .filter_map(|m| uuid_from_text(m).filter(|u| uuid_text(*u) == *m))
            .collect();
        let names: horizon_client::fast_hash::FxHashSet<&str> = members.into_iter().collect();
        horizon_client::mobs::Teams {
            player: self.player_team(),
            mobs: self
                .persist
                .uuids
                .keys()
                .filter_map(|id| {
                    if !tame_owners.contains_key(id) {
                        let own = match self.remote_player_name(*id) {
                            Some(name) => names.contains(name),
                            None => self
                                .persist
                                .uuids
                                .get(id)
                                .is_some_and(|u| uuids.contains(u)),
                        };
                        if !own {
                            return None;
                        }
                    }
                    let owner = || tame_owners.get(id).copied();
                    Some((*id, self.team_with_owner(*id, owner)?))
                })
                .collect(),
        }
    }
    /// The carts (indices into `carts`, as `near` holds them) that cart `i`
    /// pushes this tick, as `OldMinecartBehavior.pushAndPickupEntities` asks
    /// `EntitySelector.pushableBy(cart)`: a moving rideable cart keeps only
    /// what its own team's and the target's collision rules allow; a still or
    /// unrideable cart pushes every minecart in its box (no team filter).
    pub(super) fn cart_push_allowed(
        &self,
        carts: &[super::minecarts::Minecart],
        i: usize,
        near: &[u32],
    ) -> Vec<bool> {
        let v = carts[i].velocity;
        let moving =
            carts[i].kind == super::minecarts::CartKind::Rideable && v.x * v.x + v.z * v.z >= 0.01;
        if !moving {
            return vec![true; near.len()];
        }
        let own = self.team_with_owner(carts[i].id, || None);
        near.iter()
            .map(|&j| {
                let target = &carts[j as usize];
                sb::pushable_by(own, self.team_with_owner(target.id, || None), true)
            })
            .collect()
    }
    /// The mobs on the player's team (`isAlliedTo`).
    pub(super) fn player_allies(&self) -> HashSet<u32> {
        let Some(team) = self.player_team() else {
            return HashSet::new();
        };
        self.persist
            .uuids
            .iter()
            .filter(|(id, uuid)| team.players.contains(&self.scoreboard_name(**id, **uuid)))
            .map(|(id, _)| *id)
            .collect()
    }
    /// `Player.getDisplayName`: the name with the team's prefix, suffix and colour.
    pub(super) fn player_display_comp(&self) -> Comp {
        let name = literal(self.acting_player_name());
        match self.player_team() {
            Some(t) => t.formatted_name_comp(&name),
            None => name,
        }
    }
    pub(super) fn player_display_text(&self) -> Text {
        let name = Text::literal(self.acting_player_name());
        match self.player_team() {
            Some(t) => t.formatted_name(name),
            None => name,
        }
    }

    // ---- commands ------------------------------------------------------------

    /// The scoreboard names a score holder argument resolves to.
    pub(super) fn score_holder_names(
        &mut self,
        ctx: &Context,
        name: &str,
        default_wildcard: bool,
    ) -> super::commands::R<Vec<String>> {
        let mut env = GameEnv { g: self };
        Ok(
            scoreboard_cmd::holders(ctx, name, &mut env, default_wildcard)?
                .into_iter()
                .map(|h| h.name)
                .collect(),
        )
    }
    pub(super) fn cmd_scoreboard(&mut self, id: &str, ctx: &Context) -> super::commands::R<i32> {
        let mut env = GameEnv { g: self };
        let result = scoreboard_cmd::execute(id, ctx, &mut env).unwrap_or_else(|| {
            Err(horizon_client::command::CommandError::tr(
                "command.failed",
                &[],
            ))
        });
        self.sync_score_registries();
        result
    }
    /// ComponentUtils.updateForEntity for the pieces scoreboards store:
    /// `selector` and `score` components become their text.
    pub(super) fn resolve_component(&mut self, c: Comp) -> Comp {
        match c {
            Comp::Object(mut o) => {
                if let Some(sel) = o.get("selector").and_then(Comp::as_str).map(str::to_owned) {
                    let text = self.resolve_selector_text(&sel);
                    o.remove("selector");
                    o.insert("text".into(), Comp::String(text));
                } else if let Some(score) = o.get("score").cloned() {
                    let name = score.get("name").and_then(Comp::as_str).unwrap_or("");
                    let objective = score.get("objective").and_then(Comp::as_str).unwrap_or("");
                    let name = if name == "*" { PLAYER_NAME } else { name };
                    let text = self
                        .score
                        .board
                        .score(name, objective)
                        .map_or_else(String::new, |s| s.value.to_string());
                    o.remove("score");
                    o.insert("text".into(), Comp::String(text));
                }
                for key in ["extra", "with"] {
                    if let Some(Comp::Array(list)) = o.remove(key) {
                        let list = list
                            .into_iter()
                            .map(|c| self.resolve_component(c))
                            .collect();
                        o.insert(key.into(), Comp::Array(list));
                    }
                }
                // `ComponentUtils.resolveStyle`: a `show_text` hover's
                // contents resolve with the component's own context.
                if let Some(Comp::Object(hover)) = o.get_mut("hover_event")
                    && hover.get("action").and_then(Comp::as_str) == Some("show_text")
                {
                    for key in ["value", "contents"] {
                        if let Some(value) = hover.remove(key) {
                            hover.insert(key.to_owned(), self.resolve_component(value));
                        }
                    }
                }
                Comp::Object(o)
            }
            Comp::Array(list) => Comp::Array(
                list.into_iter()
                    .map(|c| self.resolve_component(c))
                    .collect(),
            ),
            other => other,
        }
    }
    pub(super) fn resolve_selector_text(&mut self, raw: &str) -> String {
        let mut reader = horizon_client::command::Reader::new(raw);
        let ty = horizon_client::command::args::ArgType::Entity {
            single: false,
            players: false,
        };
        let Ok(horizon_client::command::Arg::Entity(sel)) =
            ty.parse(&mut reader, &self.ui.registries)
        else {
            return raw.to_owned();
        };
        let names: Vec<String> = self
            .select(&sel)
            .into_iter()
            .map(|t| self.target_name(t).plain())
            .collect();
        names.join(", ")
    }

    // ---- the sidebar -----------------------------------------------------------

    /// The objective in the player's team's sidebar slot, else the sidebar's.
    fn sidebar_objective(&self) -> Option<&sb::Objective> {
        let board = &self.score.board;
        if board.display.is_empty() {
            return None;
        }
        // A server's client is in its team by its profile name.
        let name = self
            .remote
            .as_ref()
            .map_or(PLAYER_NAME, |r| r.profile_name.as_str());
        let team_slot = board
            .players_team(name)
            .and_then(|t| t.color.as_ref())
            .map(|c| format!("sidebar.team.{c}"))
            .and_then(|slot| board.display_objective(&slot));
        team_slot.or_else(|| board.display_objective(sb::SLOT_SIDEBAR))
    }
    /// The sidebar the HUD shows: its objective and its lines, for `status`.
    pub(super) fn sidebar_status(&self) -> serde_json::Value {
        let board = &self.score.board;
        let Some(objective) = self.sidebar_objective() else {
            return serde_json::Value::Null;
        };
        let scores: serde_json::Map<String, serde_json::Value> = board
            .scores
            .iter()
            .filter_map(|(holder, s)| Some((holder.clone(), s.get(&objective.name)?.value.into())))
            .collect();
        serde_json::json!({ "objective": objective.name, "title": objective.display_text().plain(), "scores": scores })
    }

    /// `Hud.extractScoreboardSidebar` / `displayScoreboardSidebar`.
    pub(super) fn draw_scoreboard(&self, batch: &mut HudBatch) {
        let board = &self.score.board;
        let Some(objective) = self.sidebar_objective() else {
            return;
        };
        let draws = hud_overlays::sidebar(
            batch.width as i32,
            batch.height as i32,
            board,
            objective,
            &self.gui.atlas.font,
            self.settings.text_background(0.3),
            self.settings.text_background(0.4),
        );
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
}

impl Game<'_> {
    /// Advance the skin slots to a new frame with what the last one drew, and
    /// store any finished skin downloads into the atlas.
    pub(super) fn flush_skin_atlas(&mut self) {
        let (ready, drawn) = {
            let mut downloads = self.skin_downloads.borrow_mut();
            (downloads.take_ready(), downloads.take_drawn())
        };
        self.skin_slots.next_frame(drawn);
        for (location, rgba) in ready {
            self.store_skin(location, rgba);
        }
    }

    pub(super) fn flush_skin_slots(&mut self) {
        self.flush_skin_atlas();
        self.client_hooks_frame();
    }
    /// What `draw_tab_list` does for the world's skins, on a frame that
    /// doesn't draw the tab list layer.
    pub(super) fn skins_frame_without_tab_list(&mut self) {
        self.flush_skin_slots();
        self.update_remote_skins();
        self.publish_tab_object_skins();
    }
    /// `Hud.extractTabList`: the player list while the player-list key is
    /// held. A local world shows it with a joined LAN guest or a `list`
    /// objective.
    pub(super) fn draw_tab_list(&mut self, batch: &mut HudBatch) {
        use horizon_client::tab_list::{self, TabInputs};
        // Player heads and the player list both draw from the same skin
        // slots: a new frame, with what the last one drew.
        self.flush_skin_slots();
        let key = self.screen == super::Screen::Playing && self.keys.held(Action::Playerlist);
        let count = self.remote.as_ref().map_or_else(
            || {
                1 + self
                    .lan
                    .as_ref()
                    .map_or(0, |h| h.hub.guests.iter().filter(|g| g.placed).count())
            },
            |r| r.listed_player_count(),
        );
        let has_objective = self.score.board.display_objective(sb::SLOT_LIST).is_some();
        let shown = tab_list::visible(
            // `Hud.extractRenderState` draws the list inside `if (!isHidden)`.
            !self.ui.hide_gui,
            key,
            self.has_singleplayer_server(),
            count,
            has_objective,
        );
        let changed = self.tab_list.set_visible(shown);
        if !tab_players_needed(shown, changed) {
            // World skins still need download polling and atlas residency checks.
            self.update_remote_skins();
            self.publish_tab_object_skins();
            return;
        }
        let (mut players, online_mode, upside_down) = match self.remote_tab_players() {
            Some(remote) => remote,
            None => {
                // The integrated server: the local player, online mode, no ping.
                let uuid = self.level.player_uuid.map_or(0, |u| {
                    u.iter()
                        .fold(0u128, |a, &w| (a << 32) | u128::from(w as u32))
                });
                let mut me = TabPlayer::new(uuid, PLAYER_NAME);
                me.game_mode = self.mode_id();
                me.skin = "entity/player/wide/steve".into();
                let guests = self.lan.as_ref().map_or(&[][..], |h| &h.hub.guests);
                let players = local_tab_players(me, guests);
                let upside_down = players
                    .iter()
                    .filter(|p| p.name == "Dinnerbone" || p.name == "Grumm")
                    .map(|p| p.uuid)
                    .collect();
                (players, true, upside_down)
            }
        };
        if changed {
            // PlayerTabOverlay.setVisible: the names, said as the list comes up.
            self.say_system_now(&tab_list::narration(&players, &self.score.board));
        }
        if !shown {
            return;
        }
        // The faces of the players the list shows.
        let faces: std::collections::HashSet<u128> = self
            .tab_list
            .displayed_ids(&players, &self.score.board)
            .iter()
            .copied()
            .collect();
        for p in players.iter_mut().filter(|p| faces.contains(&p.uuid)) {
            p.skin = self.face_skin(p.uuid, &p.skin);
        }
        let mut latency_width = tab_list::LATENCY_WIDTH;
        self.native_tab_list_latency_width(&mut latency_width);
        let draw_latency = mod_api::__private::listened(mod_api::HookId::TabListLatencyDraw);
        let board = &self.score.board;
        let objective = board.display_objective(sb::SLOT_LIST);
        let up = |id: u128| upside_down.contains(&id);
        debug_assert!(
            self.serving.is_none(),
            "a server thread calls no client hook"
        );
        let marked = horizon_hooks::engine::player_mark;

        let inputs = TabInputs {
            players: &players,
            board,
            objective,
            screen_width: batch.width as i32,
            online_mode,
            gui_ticks: self.visual_ticks() as i64,
            // Horizon has no "chat background only" option: vanilla's default (on).
            background: tab_list::row_background(
                true,
                f64::from(self.settings.text_background_opacity),
            ),
            upside_down: &up,
            mark: &marked,
        };
        let mut slots = Vec::new();
        let draws = self.tab_list.layout_with_latency(
            &inputs,
            &self.gui.atlas.font,
            latency_width,
            draw_latency.then_some(&mut slots),
        );
        let atlas = &self.gui.atlas;
        let mut start = 0;
        for slot in slots {
            let at = slot.sprite_at;
            horizon_client::hud_layout::paint(batch, atlas, &draws[start..at]);
            let mark = batch.vertices.len();
            let mut canceled = false;
            self.native_tab_list_latency_draw(
                slot.player.uuid,
                &slot.player.name,
                slot.player.latency,
                slot.bounds,
                batch,
                &mut canceled,
            );
            if batch.vertices.len() != mark {
                let [x0, y0, x1, y1] = slot.bounds.map(|n| n as f32);
                batch.clip_since(mark, x0, y0, x1, y1);
            }
            start = at + usize::from(canceled);
        }
        horizon_client::hud_layout::paint(batch, atlas, &draws[start..]);
    }
}

fn tab_players_needed(shown: bool, changed: bool) -> bool {
    shown || changed
}

#[test]
fn hidden_tab_skips_players_except_for_visibility_narration() {
    use horizon_client::tab_list;
    for count in [1, 150, 1000] {
        let shown = tab_list::visible(true, false, false, count, false);
        assert!(!tab_players_needed(shown, false));
        assert!(
            tab_players_needed(shown, true),
            "closing narration needs names"
        );
        let shown = tab_list::visible(true, true, false, count, false);
        assert!(tab_players_needed(shown, false));
    }
}

/// The host and guests that have entered the world, rebuilt from live state.
pub(super) fn local_tab_players(me: TabPlayer, guests: &[Guest]) -> Vec<TabPlayer> {
    let mut players = vec![me];
    players.extend(guests.iter().filter(|g| g.placed).map(|g| {
        let mut player = TabPlayer::new(g.uuid, &g.name);
        player.game_mode = g.game_mode;
        player.latency = g.latency.load(std::sync::atomic::Ordering::Relaxed);
        player
    }));
    players
}

/// `ScoreHolder.getFeedbackDisplayName`: the holder's display name with its
/// hover replaced by `HoverEvent.ShowText` of its scoreboard name (a player's
/// name, an entity's UUID string); the insertion stays.
fn feedback_name(display: Text, scoreboard_name: &str) -> Text {
    let mut component = display.component();
    if let serde_json::Value::Object(o) = &mut component {
        o.insert(
            "hover_event".into(),
            serde_json::json!({"action": "show_text", "value": scoreboard_name}),
        );
    }
    display.with_component(component)
}

/// `TriggerCommand.suggestObjectives`: the trigger objectives `holder` has an
/// unlocked score in.
pub(super) fn trigger_objectives_for(board: &Scoreboard, holder: &str) -> Vec<String> {
    let mut names: Vec<String> = board
        .objectives
        .iter()
        .filter(|o| o.criteria == "trigger")
        .filter(|o| board.score(holder, &o.name).is_some_and(|s| !s.locked))
        .map(|o| o.name.clone())
        .collect();
    names.sort();
    names
}

/// The commands' view of the game.
struct GameEnv<'a, 'b> {
    g: &'a mut Game<'b>,
}
impl Env for GameEnv<'_, '_> {
    fn sb(&self) -> &Scoreboard {
        &self.g.score.board
    }
    fn sb_mut(&mut self) -> &mut Scoreboard {
        &mut self.g.score.board
    }
    fn select(&mut self, selector: &Selector) -> Vec<Holder> {
        // Found where the command was typed, among every region's players too (region_scatter.rs, `holder_pins`).
        if let Some(found) = self.g.pinned_holders(selector) {
            return found;
        }
        let found = self.g.select(selector);
        found
            .into_iter()
            .filter_map(|t| self.g.holder_for(t))
            .collect()
    }
    fn named(&mut self, name: &str) -> Holder {
        if name.eq_ignore_ascii_case(self.g.acting_player_name()) && self.g.player.is_some() {
            return self
                .g
                .holder_for(Target::Player)
                .unwrap_or_else(|| Holder::named(name));
        }
        match self.g.target_of_holder(name) {
            Some(t) => self.g.holder_for(t).unwrap_or_else(|| Holder::named(name)),
            None => Holder::named(name),
        }
    }
    fn source(&mut self) -> Option<(Holder, bool)> {
        let entity = match self.g.command_source {
            Some(s) => s.entity,
            None => Some(Target::Player),
        }?;
        let name = match entity {
            Target::Player => self.g.acting_player_name().to_owned(),
            Target::Mob(id) | Target::Item(id) => uuid_text(self.g.uuid_for(id)),
            _ => return None,
        };
        let text = feedback_name(self.g.target_name(entity), &name);
        Some((
            Holder {
                display: Some(literal(&text.plain())),
                text,
                name,
            },
            entity == Target::Player,
        ))
    }
    fn resolve(&mut self, c: Comp) -> Comp {
        self.g.resolve_component(c)
    }
    fn feedback(&mut self, message: Text) {
        self.g.feedback(message);
    }
}

#[cfg(test)]
mod tab_list_tests {
    use super::*;
    use horizon_client::{
        lan::{Joined, PlayerSender},
        tab_list,
    };
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
        mpsc,
    };

    fn guest(uuid: u128, name: &str) -> Guest {
        let (tx, _rx) = mpsc::channel();
        Guest::new(
            Joined {
                conn: uuid as u32,
                uuid,
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(42)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            uuid as i32,
            [0.0, 64.0, 0.0],
            8,
        )
    }

    #[test]
    fn lan_tab_list_tracks_join_and_disconnect() {
        let me = TabPlayer::new(1, PLAYER_NAME);
        let mut guests = vec![guest(2, "Alex")];
        let players = local_tab_players(me.clone(), &guests);
        assert_eq!(players.as_slice(), std::slice::from_ref(&me));
        assert!(!tab_list::visible(true, true, true, players.len(), false));

        guests[0].placed = true;
        let players = local_tab_players(me.clone(), &guests);
        assert_eq!(players.len(), 2);
        assert_eq!(players[0], me);
        assert_eq!(players[1].uuid, 2);
        assert_eq!(players[1].name, "Alex");
        assert!(tab_list::visible(true, true, true, players.len(), false));
        assert!(!tab_list::visible(true, false, true, players.len(), false));

        guests.clear();
        let players = local_tab_players(me, &guests);
        assert_eq!(players.len(), 1);
        assert!(!tab_list::visible(true, true, true, players.len(), false));
        assert!(tab_list::visible(true, true, true, players.len(), true));
        // F1 (`Hud.isHidden`) takes the list away: `extractRenderState` draws
        // it inside `if (!isHidden)`, the key and the objective aside.
        assert!(!tab_list::visible(false, true, true, players.len(), true));
        assert!(!tab_list::visible(false, true, false, 2, false));
    }

    #[test]
    fn lan_tab_list_reads_current_guest_state() {
        let me = TabPlayer::new(1, PLAYER_NAME);
        let mut guests = vec![guest(2, "Alex"), guest(3, "Grumm")];
        for guest in &mut guests {
            guest.placed = true;
        }
        guests[0].game_mode = tab_list::SPECTATOR;
        let players = local_tab_players(me.clone(), &guests);
        assert_eq!(players.len(), 3);
        assert_eq!(players[1].game_mode, tab_list::SPECTATOR);
        assert_eq!(players[1].latency, 42);
        assert_eq!(players[1].skin, tab_list::default_skin(2));
        assert_eq!(players[2].name, "Grumm");

        guests[0].game_mode = 1;
        guests[0].latency.store(123, Ordering::Relaxed);
        guests.remove(1);
        let players = local_tab_players(me, &guests);
        assert_eq!(players.len(), 2);
        assert_eq!(players[1].game_mode, 1);
        assert_eq!(players[1].latency, 123);
    }
}

#[cfg(test)]
mod team_tests {
    use super::*;
    /// #14279: `ScoreHolder.getFeedbackDisplayName` keeps the display name and
    /// its insertion, and shows the scoreboard name (an entity's UUID) on hover.
    #[test]
    fn a_feedback_name_shows_the_scoreboard_name_on_hover() {
        let uuid = "00000001-0000-0002-0000-000300000004";
        let display = Text::translate("entity.minecraft.pig", &[]).with_component_fields(vec![
            (
                "hover_event".into(),
                serde_json::json!({"action": "show_entity", "id": "minecraft:pig", "uuid": uuid}),
            ),
            ("insertion".into(), uuid.into()),
        ]);
        let c = feedback_name(display, uuid).component();
        assert_eq!(c["translate"], "entity.minecraft.pig");
        assert_eq!(c["insertion"], uuid);
        assert_eq!(
            c["hover_event"],
            serde_json::json!({"action": "show_text", "value": uuid})
        );
    }

    const WOLF: [i32; 4] = [1, 2, 3, 4];
    const CAT: [i32; 4] = [5, 6, 7, 8];
    const STEVE: [i32; 4] = [9, 10, 11, 12];

    /// The player in place is on `red`, the cat on `blue`; nobody else is on a
    /// team (`Game::mob_team` names the player by profile, a mob by UUID).
    fn board() -> Scoreboard {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_to_team("Steve", "red");
        board.add_team("blue");
        board.add_to_team(&uuid_text(CAT), "blue");
        board
    }

    fn team_name(team: Option<&sb::Team>) -> Option<&str> {
        team.map(|t| t.name.as_str())
    }

    #[test]
    fn a_tamed_pet_with_no_team_answers_its_owners() {
        let board = board();
        let wolf = uuid_text(WOLF);
        assert_eq!(
            team_name(pet_team(&board, &wolf, Some("Steve"))),
            Some("red")
        );
    }

    #[test]
    fn a_pet_with_its_own_team_answers_that_one() {
        let board = board();
        let cat = uuid_text(CAT);
        assert_eq!(
            team_name(pet_team(&board, &cat, Some("Steve"))),
            Some("blue")
        );
    }

    #[test]
    fn an_untamed_pet_answers_no_team() {
        let board = board();
        let wolf = uuid_text(WOLF);
        // `mob_team` names no owner for a pet that is not tamed.
        assert_eq!(pet_team(&board, &wolf, None), None);
    }

    #[test]
    fn a_pet_owned_by_a_pet_reaches_the_root_owner() {
        let board = board();
        // The wolf's owner is the cat, whose own owner is the player: the
        // wolf answers the player's team, not the cat's.
        let pet_owner = |pet: [i32; 4]| (pet == CAT).then_some(STEVE);
        let root = root_owner(CAT, pet_owner);
        assert_eq!(root, Some(STEVE));
        let root_name = if root == Some(STEVE) {
            "Steve"
        } else {
            "nobody"
        };
        assert_eq!(
            team_name(pet_team(&board, &uuid_text(WOLF), Some(root_name))),
            Some("red")
        );
        // An owner loop (only `/data` can make one) revisits a UUID in the
        // seen-set: no root owner, as vanilla answers.
        let looped = |uuid: [i32; 4]| Some(if uuid == WOLF { CAT } else { WOLF });
        assert_eq!(root_owner(WOLF, looped), None);
        // So does a pet that owns itself.
        assert_eq!(root_owner(WOLF, Some), None);
    }

    #[test]
    fn air_score_follows_the_air_supply_and_updates_only_on_change() {
        let mut rec = Recorded::default();
        let first = rec.changed_scores(20, 120, 0, 0, 0);
        assert!(first.contains(&(sb::CRITERIA_AIR, 120)));
        assert!(rec.changed_scores(20, 120, 0, 0, 0).is_empty());
        assert_eq!(
            rec.changed_scores(20, 119, 0, 0, 0),
            vec![(sb::CRITERIA_AIR, 119)]
        );
        assert_eq!(
            rec.changed_scores(20, -5, 0, 0, 0),
            vec![(sb::CRITERIA_AIR, -5)]
        );
    }
}

#[cfg(test)]
mod criterion_tests;

#[cfg(test)]
mod empty_tag_tests;
#[cfg(test)]
mod guest_advancement_tests;
#[cfg(test)]
mod team_without_members_tests;

#[cfg(test)]
mod source_holder_tests;

#[cfg(test)]
mod selector_option_tests;
