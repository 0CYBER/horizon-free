//! Commands across regions (docs/hosting.md, "Commands across regions").
//!
//! With regions on, a region holds only its part of its level and its own players, so a name, `@a` or `@e` finds
//! only what is in the game that runs the command. A command that works through such targets is not run on one
//! game alone, and no region comes home for it:
//!
//! - it runs where it was typed (the sender's region, the server thread's game for the console and a tick
//!   function), on what that game holds;
//! - and, when a selector may find targets elsewhere, the same command (already parsed) is sent as a task to the
//!   regions that may hold them: the one region that holds a named player, or every region and the server
//!   thread's game for `@a` and `@e`. Each runs it at its next tick **as the same sender** (name, permission,
//!   position), so the effect happens in the region that holds the target;
//! - each region answers with whether it did anything and what it would have told the sender; the sender is told
//!   the lines of the regions where it did something, or the sender's own region's failure where it did nothing
//!   anywhere ([`merged_lines`](super::super::region_tasks::merged_lines)).
//!
//! - a command on blocks (`/setblock`, `/fill`, `/clone`...) or on what only the server thread's game keeps (the
//!   scoreboard, storage, bossbars...) is given whole to the game that holds them ([`runs_at`], `command_home`);
//!   an area two games share is refused ("not loaded"). An `execute` test on such things gives the rest of its
//!   chain there (`test_home`);
//! - `@p`, `@r` and a players' `limit=`/`sort=` pick among every region's players from the shared roster
//!   (`pin_picks`); the games the command runs in find the picked players they hold;
//! - any other pick of a few (`@n`, `@e` with `limit=`/`sort=`, players by `tag=`, `scores=`, `team=`...) and the
//!   selectors of an `execute` chain's leading tests (`if entity`, `if score`) ask every game for its candidates
//!   and hold the command until they answer (`ask_picks`): it then runs where it was typed, as its sender, with
//!   the picks sorted and cut once among all of them, and a test counting every game's matches;
//! - `execute store` adds up every game's result (`store_across` in execute.rs).
//!
//! A game that runs a command sent for the targets it holds never sends it on; one given a command whole may, once.
use super::{Arg, Context, Dim, Game, R, Selector, Sort, err};
use crate::game::region_map::RegionId;
use crate::game::region_tasks::{Outcome, SERVER, Spread};
use horizon_client::scoreboard_cmd::Holder;
use horizon_client::text::Text;
use horizon_core::random::RandomSource;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Who typed a command that runs in another region: the name and permission it runs with, and where it was typed.
#[derive(Clone, Debug)]
pub(in crate::game) struct RemoteSource {
    /// The display name of the source (`/msg` is from them), None for the server.
    pub name: Option<String>,
    /// The connection of the player in the sender's hub: the operators' copy of the feedback skips them.
    pub conn: Option<u32>,
    pub permission: u8,
    pub pos: [f64; 3],
    pub rot: [f32; 2],
    /// The level `execute in` named (a teleport goes there).
    pub level: Option<Dim>,
    /// The level the command runs in (the source's): the server's game puts it in place.
    pub dim: Dim,
    pub silent: bool,
    /// The game that sent it gave the whole command to this one (a command on a place another game owns, or one
    /// only the server's game runs): it may send it on to the regions that hold its targets, as the first game
    /// would have.
    pub routed: bool,
    /// How many times the command was given to another game: one given twice runs where it lands, whatever owns
    /// its place by then.
    pub hops: u8,
}

/// A command, parsed, on its way to the regions.
pub(in crate::game) struct Part {
    id: u64,
    root: Context,
    ctx: Context,
    src: RemoteSource,
    /// Where it was sent, and who has run it: a merge waits until it would not run it twice.
    spread: Arc<Spread>,
    /// The players its selectors that pick a few picked among every region's (`pin_picks`).
    pins: Vec<(Selector, Vec<u128>)>,
    /// The score holders its selectors found in the game that gave it on (`holder_pins`).
    holders: Vec<(Selector, Vec<Holder>)>,
    /// The game that sent it adds up every region's result for its `store`s (`scatter_sums`): one that runs it
    /// for the targets it holds calls none.
    sums: bool,
    /// `root` is the rest of an `execute` chain from a test (`if`, `unless`) on what another game holds
    /// (`test_home`): it runs from there, with the source the chain had at the test.
    from_test: bool,
}

/// Where a command with selectors that may find targets elsewhere goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::game) enum Plan {
    /// To the region that holds this player (they are not in this game).
    Entity(u128),
    /// To the regions that hold these players, each as [`Plan::Entity`].
    Players(Vec<u128>),
    /// To every other region and the server thread's game.
    All,
    /// To these games: the owners of the ground a selector's volume covers.
    Games(Vec<RegionId>),
}

/// Where a leaf command runs ([`runs_at`]).
#[derive(Debug, PartialEq)]
enum Runs {
    /// Where it was typed: its effects are on the targets its selectors find, which reach the other regions, or on
    /// the level's own state, which the global tick shares.
    Here,
    /// In the server thread's game: what only it keeps (the lists of operators and bans, datapacks, the world
    /// border, forced chunks, schedules, the server's own controls).
    Server,
    /// In the game that owns the blocks it reads or writes: the points (`Coords` arguments, the source's own
    /// position for a missing one) and the boxes (pairs of corners) named.
    At {
        points: &'static [&'static str],
        boxes: &'static [(&'static str, &'static str)],
    },
}

/// Where the leaf command `id` (with its parsed `ctx`) runs with regions out.
fn runs_at(id: &str, ctx: &Context) -> Runs {
    fn at(points: &'static [&'static str], boxes: &'static [(&'static str, &'static str)]) -> Runs {
        Runs::At { points, boxes }
    }
    match id {
        "setblock" => at(&["pos"], &[]),
        "fill" | "fillbiome" => at(&[], &[("from", "to")]),
        // The destination box is the source box moved (`clone_runs_at`).
        "clone" => at(&["destination"], &[("begin", "end")]),
        "summon" | "particle" | "place" | "place.feature" | "place.jigsaw" | "place.structure" => {
            at(&["pos"], &[])
        }
        "compute" => at(&["computePos"], &[]),
        // A block's data or slots: where the block is. Storage is every region's copy of the global tick's
        // (global_scores.rs); an entity's reaches its region.
        id if id.starts_with("data.") || id.starts_with("item") || id.starts_with("loot.") => {
            if ctx.get("targetPos").is_some() || ctx.get("sourcePos").is_some() {
                at(&["targetPos", "sourcePos"], &[])
            } else if !ctx.has("storage")
                && ctx
                    .get("source")
                    .is_some_and(|a| matches!(a, Arg::Resource(_)))
            {
                Runs::Server
            } else {
                Runs::Here
            }
        }
        // The scoreboard, the teams and the boss bars: the region's copy of the global tick's, whose changes the
        // global tick takes in (global_scores.rs).
        id if ["scoreboard.", "team.", "bossbar.", "trigger"]
            .iter()
            .any(|p| id.starts_with(p)) =>
        {
            Runs::Here
        }
        id if effect_on_targets(id) => Runs::Here,
        "teleport.location"
        | "teleport.destination"
        | "teleport.targets.destination"
        | "spawnpoint"
        | "spectate"
        | "ride.mount"
        | "ride.dismount"
        | "transfer"
        | "say"
        | "me"
        | "teammsg"
        | "help"
        | "seed"
        | "version"
        | "tps"
        | "mspt"
        | "weather"
        | "gamerule"
        | "warden_spawn_tracker.clear"
        | "warden_spawn_tracker.set"
        | "return.value"
        | "return.fail"
        | "native_mod_command" => Runs::Here,
        id if [
            "time.",
            "waypoint.",
            "dialog.",
            "posteffect.",
            "modprofile.",
        ]
        .iter()
        .any(|p| id.starts_with(p)) =>
        {
            Runs::Here
        }
        _ => Runs::Server,
    }
}

/// The commands whose effects are on the entities their selectors find, and nothing else: they may be sent to
/// the regions that hold the targets. (`function` is here for `execute as @a run function`: its lines run in each
/// region for its own entities.)
fn effect_on_targets(id: &str) -> bool {
    matches!(
        id,
        "give"
            | "kill"
            | "enchant"
            | "tellraw"
            | "title"
            | "experience"
            | "advancement"
            | "gamemode"
            | "clear"
            | "damage"
            | "msg"
            | "kick"
            | "rotate"
            | "swing"
            | "playsound"
            | "stopsound"
            | "function"
            | "item"
            | "item.modify"
            | "teleport.targets.location"
    ) || ["effect.", "data.", "tag.", "attribute.", "recipe."]
        .iter()
        .any(|p| id.starts_with(p))
}

/// The players a plan sends a command to, one by one (None: it goes to games, not players).
fn players_of(p: &Plan) -> Option<Vec<u128>> {
    match p {
        Plan::Entity(u) => Some(vec![*u]),
        Plan::Players(u) => Some(u.clone()),
        Plan::All | Plan::Games(_) => None,
    }
}

/// Sends `part` to the game that holds the player `uuid`; one that is gone answers that nothing ran.
fn send_to_player(
    tasks: &crate::game::region_tasks::Tasks,
    uuid: u128,
    part: &Arc<Part>,
    tx: &Sender<Outcome>,
) {
    let (part, answer, gone) = (Arc::clone(part), tx.clone(), tx.clone());
    tasks.entity(
        uuid,
        move |owner| owner.run_scatter_part(&part, answer),
        Some(Box::new(move |_| {
            let _ = gone.send(Outcome::default());
        })),
    );
}

/// Joins what each selector of a command asks for: the players or the games all of them name, else every
/// region.
fn combine(plans: impl IntoIterator<Item = Plan>) -> Option<Plan> {
    let mut one: Option<Plan> = None;
    for p in plans {
        one = Some(match (p, one) {
            (Plan::All, _) => return Some(Plan::All),
            (p, None) => p,
            (Plan::Games(mut a), Some(Plan::Games(b))) => {
                a.extend(b);
                a.sort_unstable();
                a.dedup();
                Plan::Games(a)
            }
            (p, Some(o)) => match players_of(&p).zip(players_of(&o)) {
                Some((mut a, b)) => {
                    a.extend(b);
                    a.sort_unstable();
                    a.dedup();
                    match a[..] {
                        [u] => Plan::Entity(u),
                        _ => Plan::Players(a),
                    }
                }
                None => return Some(Plan::All),
            },
        });
    }
    one
}

/// The selectors that decide where the command `root`/`ctx` is also sent: an `execute`'s first fork on entities
/// (`as`, `at`) when no test (`if`, `unless`) comes before it, or the selectors of a command that is an effect on
/// its targets. None for any other command (an `execute` with no fork leaves it to its command).
fn plan_selectors<'c>(root: &'c Context, ctx: &'c Context) -> Vec<&'c Selector> {
    match root.literals.first().map(String::as_str) {
        Some("execute") => {
            if !root.last_child().command.is_some_and(effect_on_targets) {
                return Vec::new();
            }
            let mut c = root;
            loop {
                let word = c
                    .literals
                    .iter()
                    .map(String::as_str)
                    .find(|w| *w != "execute")
                    .unwrap_or("");
                match word {
                    "as" | "at" => {
                        return match c.get("targets") {
                            Some(Arg::Entity(s)) => vec![s],
                            _ => Vec::new(),
                        };
                    }
                    "if" | "unless" => return Vec::new(),
                    _ => {}
                }
                // No fork on entities: the command decides for itself when the chain reaches it, with the source
                // the chain gave it (`execute positioned ... run give @p`, `execute store ... run kill @e`).
                let Some(next) = c.child.as_deref() else {
                    return Vec::new();
                };
                c = next;
            }
        }
        Some("return") => Vec::new(),
        _ if ctx.command.is_some_and(effect_on_targets) => selectors(ctx).collect(),
        _ => Vec::new(),
    }
}

/// A selector that picks a few players by where they stand or at random (`@p`, `@r`, `limit=`, `sort=`) and
/// whose every filter a player in another region can be checked against from the shared roster: the place, the
/// level and the name.
fn picks_players_by_place(s: &Selector) -> bool {
    let players_only =
        !s.include_entities || matches!(&s.types[..], [(ty, false)] if ty == "minecraft:player");
    !s.is_self()
        && s.player_name.is_none()
        && s.uuid.is_none()
        && s.token.is_none()
        && players_only
        && (s.limit != usize::MAX || !matches!(s.sort, Sort::Arbitrary))
        && s.tags.is_empty()
        && s.gamemodes.is_empty()
        && s.level.is_none()
        && s.x_rotation.is_none()
        && s.y_rotation.is_none()
        && s.scores.is_empty()
        && s.teams.is_empty()
        && s.nbt.is_empty()
        && s.advancements.is_empty()
        && s.predicates.is_empty()
}

fn selectors(c: &Context) -> impl Iterator<Item = &Selector> {
    c.args.iter().filter_map(|a| match &a.value {
        Arg::Entity(s) => Some(s),
        _ => None,
    })
}

impl Game<'_> {
    /// Whether another game may hold what a selector looks for: this is a region's game, or the server thread's
    /// with regions ticking on threads of their own.
    pub(in crate::game) fn other_games(&self) -> bool {
        self.regions.link.is_some() || self.regions.tasks.any_live()
    }

    /// This game's queue: its region's, or the server thread's ([`SERVER`]).
    pub(in crate::game) fn queue_id(&self) -> RegionId {
        self.regions.link.as_ref().map_or(SERVER, |l| l.id)
    }

    /// The level the running command's source is in.
    fn source_dim(&self) -> Dim {
        self.command_source.map_or(self.dim, |s| s.dimension)
    }

    /// The games that own the chunks from `a` to `b` (block corners, any order) of the level `dim`.
    fn owners_of_box(&self, dim: Dim, a: [i32; 3], b: [i32; 3]) -> Vec<RegionId> {
        let (x0, x1) = ((a[0].min(b[0])) >> 4, (a[0].max(b[0])) >> 4);
        let (z0, z1) = ((a[2].min(b[2])) >> 4, (a[2].max(b[2])) >> 4);
        let tasks = &self.regions.tasks;
        let mut owners: Vec<RegionId> = Vec::new();
        for x in x0..=x1 {
            for z in z0..=z1 {
                let o = tasks.owner(dim, (x, z));
                if !owners.contains(&o) {
                    owners.push(o);
                }
            }
        }
        owners
    }

    /// The block a `Coords` argument names from the source in place; the source's own block for one left out.
    fn block_of(&self, ctx: &Context, name: &str) -> Option<[i32; 3]> {
        match ctx.get(name) {
            Some(Arg::Coords(c)) => Some(self.resolve_coords(c).map(|v| v.floor() as i32)),
            _ => None,
        }
    }

    /// Where the leaf command `ctx` has to run, with the source now in place, when it is not this game: the
    /// region that owns the blocks it works on, or the server thread's game for what only that one keeps. None
    /// runs it here. An area that more than one game owns (two regions, or a region and the ground none owns) is
    /// refused as vanilla refuses an area that is not all loaded: no one game holds all of it.
    pub(in crate::game) fn command_home(
        &self,
        root: &Context,
        ctx: &Context,
    ) -> R<Option<RegionId>> {
        if !self.other_games()
            || matches!(
                root.literals.first().map(String::as_str),
                Some("execute" | "return")
            )
        {
            return Ok(None);
        }
        if self
            .regions
            .remote_source
            .as_ref()
            .is_some_and(|s| s.hops >= 2)
        {
            return Ok(None);
        }
        let here = self.queue_id();
        let id = ctx.command.unwrap_or("");
        let home = match runs_at(id, ctx) {
            Runs::Here => return Ok(None),
            Runs::Server => SERVER,
            Runs::At { points, boxes } => {
                let dim = self.source_dim();
                let mut owners: Vec<RegionId> = Vec::new();
                let mut add = |list: Vec<RegionId>| {
                    for o in list {
                        if !owners.contains(&o) {
                            owners.push(o);
                        }
                    }
                };
                let mut named = false;
                for (a, b) in boxes {
                    if let (Some(a), Some(b)) = (self.block_of(ctx, a), self.block_of(ctx, b)) {
                        named = true;
                        let (from, to) = if id == "clone" {
                            (
                                self.clone_level(ctx, "sourceDimension").unwrap_or(dim),
                                self.clone_level(ctx, "targetDimension").unwrap_or(dim),
                            )
                        } else {
                            (dim, dim)
                        };
                        add(self.owners_of_box(from, a, b));
                        if id == "clone"
                            && let Some(d) = self.block_of(ctx, "destination")
                        {
                            let far = [0, 1, 2].map(|i| d[i] + (b[i] - a[i]).abs());
                            add(self.owners_of_box(to, d, far));
                        }
                    }
                }
                if id != "clone" {
                    for name in points {
                        if let Some(p) = self.block_of(ctx, name) {
                            named = true;
                            add(self.owners_of_box(dim, p, p));
                        }
                    }
                }
                if !named {
                    // `summon zombie`, `particle flame`: at the source's own place.
                    let p = self.source_position().map(|v| v.floor() as i32);
                    add(self.owners_of_box(dim, p, p));
                }
                match owners[..] {
                    [one] => one,
                    [] => return Ok(None),
                    _ => return Err(err("argument.pos.unloaded", &[])),
                }
            }
        };
        Ok((home != here).then_some(home))
    }

    /// A `clone` level argument, when it names one.
    fn clone_level(&self, ctx: &Context, name: &str) -> Option<Dim> {
        match ctx.get(name) {
            Some(Arg::Resource(id)) => Some(Dim::from_id(id)),
            _ => None,
        }
    }

    /// Where a selector looks beyond this game, if it does: a named player in another region, `@a` and `@e` that
    /// no limit or sort narrows (every region; only those that own the ground of a volume or a distance it names).
    fn far_selector(&self, s: &Selector) -> Option<Plan> {
        if s.is_self() {
            return None;
        }
        if let Some(uuids) = self.pinned(s) {
            let away: Vec<u128> = uuids
                .into_iter()
                .filter(|u| self.target_by_uuid(*u).is_none())
                .collect();
            return combine(away.into_iter().map(Plan::Entity));
        }
        if let Some(name) = &s.player_name {
            if self.player_named(name).is_some() {
                return None;
            }
            return self.remote_player_of(s).map(|(uuid, _)| Plan::Entity(uuid));
        }
        if let Some(uuid) = s.uuid {
            if self.target_by_uuid(uuid).is_some() {
                return None;
            }
            return Some(
                self.remote_player_of(s)
                    .map_or(Plan::All, |(uuid, _)| Plan::Entity(uuid)),
            );
        }
        let unbounded = matches!(s.kind, 'a' | 'e')
            && s.limit == usize::MAX
            && matches!(s.sort, Sort::Arbitrary);
        if !unbounded {
            return None;
        }
        if !s.world_limited() {
            return Some(Plan::All);
        }
        // A volume (`dx`/`dy`/`dz`) or a largest distance: the owners of the ground it covers in the source's
        // level. Only a lower bound on the distance reaches anywhere.
        let p = self.source_position();
        let origin = [0, 1, 2].map(|i| s.pos[i].unwrap_or(p[i]));
        let (lo, hi) = if s.delta.iter().any(Option::is_some) {
            let d = s.delta.map(|d| d.unwrap_or(0.0));
            (
                [0, 1, 2].map(|i| origin[i].min(origin[i] + d[i])),
                [0, 1, 2].map(|i| origin[i].max(origin[i] + d[i]) + 1.0),
            )
        } else if let Some((_, Some(max))) = s.distance {
            (origin.map(|v| v - max), origin.map(|v| v + max))
        } else {
            let owners = self.regions.tasks.live();
            let mut all = owners;
            all.push(SERVER);
            return Some(Plan::Games(all));
        };
        let owners = self.owners_of_box(
            self.source_dim(),
            lo.map(|v| v.floor() as i32),
            hi.map(|v| v.floor() as i32),
        );
        let here = self.queue_id();
        (owners.iter().any(|o| *o != here)).then_some(Plan::Games(owners))
    }

    /// Whether this game may send the command it runs on to other games: the first game that runs it does, and so
    /// does one it was routed to whole; one that runs it for the targets it holds does not.
    fn may_send_on(&self) -> bool {
        self.regions.remote_source.as_ref().is_none_or(|s| s.routed)
    }

    /// Where the command `root`/`ctx` is also sent, None for a command that stays in this game. For an `execute`
    /// it is its first fork on entities (`as`, `at`) that decides: every region runs the chain for the executors
    /// it holds. A chain that tests (`if`, `unless`) before it forks, or that forks on `@s`, stays here, and so
    /// does each line of a function until it reaches its own command.
    pub(in crate::game) fn scatter_plan(&self, root: &Context, ctx: &Context) -> Option<Plan> {
        if !self.other_games() || !self.may_send_on() || self.exec.in_scatter {
            return None;
        }
        combine(
            plan_selectors(root, ctx)
                .into_iter()
                .filter_map(|s| self.far_selector(s)),
        )
    }

    /// The selectors of the command `root`/`ctx` that pick a few players (`@p`, `@r`, `limit=`, `sort=`), picked
    /// among the players of every region and level at once (where they stood at the end of their region's last
    /// tick), as vanilla picks among all of a server's: the game that runs the command, and each it sends it to,
    /// finds the picked players it holds. Only a selector whose filters the shared roster can answer (the place,
    /// the level, the name) is picked so; one with any other filter (`tag=`, `scores=`, `gamemode=`...) picks
    /// among this game's players alone.
    pub(in crate::game) fn pin_picks(&mut self, root: &Context, ctx: &Context) {
        if !self.other_games()
            || !self.may_send_on()
            || self.exec.in_scatter
            || !self.lan.as_ref().is_some_and(|h| h.hub.has_roster_others())
        {
            return;
        }
        // A fork after other modifiers (`execute positioned ... as @p`) would pick from a place this game has not
        // reached yet: it picks among this game's players.
        let first = root
            .literals
            .iter()
            .map(String::as_str)
            .find(|w| *w != "execute");
        if root.literals.first().map(String::as_str) == Some("execute")
            && !matches!(first, Some("as" | "at"))
        {
            return;
        }
        let picks: Vec<Selector> = plan_selectors(root, ctx)
            .into_iter()
            .filter(|s| picks_players_by_place(s) && self.pinned(s).is_none())
            .cloned()
            .collect();
        for s in picks {
            let uuids = self.pick_players(&s);
            self.exec.pins.push((s, uuids));
        }
    }

    /// The players `s` picks among this game's and every other region's (`EntitySelector.findPlayers`, sorted
    /// and cut to its limit).
    fn pick_players(&mut self, s: &Selector) -> Vec<u128> {
        let p = self.source_position();
        let origin = [0, 1, 2].map(|i| s.pos[i].unwrap_or(p[i]));
        let every = Selector {
            limit: usize::MAX,
            sort: Sort::Arbitrary,
            ..s.clone()
        };
        let mut found: Vec<(u128, [f64; 3])> = self
            .select(&every)
            .into_iter()
            .filter_map(|t| Some((self.pick_uuid(t)?, self.target_position(t)?)))
            .collect();
        for (uuid, _, at) in self.roster_candidates(s, origin) {
            if !found.iter().any(|(u, _)| *u == uuid) {
                found.push((uuid, at));
            }
        }
        let d2 = |at: &[f64; 3]| -> f64 { (0..3).map(|i| (at[i] - origin[i]).powi(2)).sum() };
        match s.sort {
            Sort::Nearest => found.sort_by(|a, b| d2(&a.1).total_cmp(&d2(&b.1))),
            Sort::Furthest => found.sort_by(|a, b| d2(&b.1).total_cmp(&d2(&a.1))),
            Sort::Random => {
                for i in (1..found.len()).rev() {
                    let j = self.world.random.next_int_bound(i as i32 + 1).unwrap_or(0) as usize;
                    found.swap(i, j);
                }
            }
            Sort::Arbitrary => {}
        }
        found
            .into_iter()
            .take(s.limit.max(1))
            .map(|(u, _)| u)
            .collect()
    }

    /// The players of other regions and levels that pass the selector `s` (from `origin`) as far as the shared
    /// roster tells: their UUID, name and place. Only meant for a selector whose every filter it can check
    /// ([`picks_players_by_place`] but for the limit).
    fn roster_candidates(&self, s: &Selector, origin: [f64; 3]) -> Vec<(u128, String, [f64; 3])> {
        let level = self.source_dim().id();
        let others = self
            .lan
            .as_ref()
            .map(|h| h.hub.roster_others_list())
            .unwrap_or_default();
        let mut found = Vec::new();
        let area = s.delta.iter().any(Option::is_some).then(|| {
            super::selector_bounds::selector_box(origin, s.delta.map(|d| d.unwrap_or(0.0)))
        });
        for e in others {
            let Some(place) = e.place else { continue };
            if s.world_limited() && place.dimension != level {
                continue;
            }
            let name = e.info.name.clone().unwrap_or_default();
            if s.names.iter().any(|(n, neg)| (*n == name) == *neg) {
                continue;
            }
            let at = place.position;
            if let Some(area) = area {
                // A standing player's box (`EntityType.PLAYER`'s 0.6 by 1.8).
                let body = horizon_core::geometry::Aabb::new(
                    horizon_core::geometry::Vec3::new(at[0] - 0.3, at[1], at[2] - 0.3),
                    horizon_core::geometry::Vec3::new(at[0] + 0.3, at[1] + 1.8, at[2] + 0.3),
                );
                if !area.intersects(body) {
                    continue;
                }
            }
            let d2: f64 = (0..3).map(|i| (at[i] - origin[i]).powi(2)).sum();
            if let Some((lo, hi)) = s.distance
                && (lo.is_some_and(|l| d2 < l * l) || hi.is_some_and(|h| d2 > h * h))
            {
                continue;
            }
            found.push((e.uuid, name, at));
        }
        found
    }

    /// The score holders a scoreboard command run here finds, set for it to use ([`Self::pinned_holders`]) while
    /// it runs, the ones it replaces returned: `@a` finds the players of every region, whose scores are in the
    /// region's copy of the board too. None when no other game holds players, or `root` names no score holder.
    pub(in crate::game) fn pin_holders(
        &mut self,
        root: &Context,
    ) -> Option<Vec<(Selector, Vec<Holder>)>> {
        if !self.other_games()
            || matches!(
                root.literals.first().map(String::as_str),
                Some("execute" | "return")
            )
            || !root.args.iter().any(|a| {
                matches!(
                    a.value,
                    Arg::ScoreHolder(horizon_client::command::args::ScoreHolderArg::Selector(_))
                )
            })
        {
            return None;
        }
        let pins = self.holder_pins(root);
        Some(std::mem::replace(&mut self.exec.holder_pins, pins))
    }

    /// The score holders the selectors of the command `root` find (each node of its chain), for one this game gives to another
    /// or runs itself: `@s` and a pick are found here, `@a` and `@e` here and, for `@a` with no filter the roster
    /// cannot check, among the players of every region too.
    fn holder_pins(&mut self, root: &Context) -> Vec<(Selector, Vec<Holder>)> {
        let mut out = self.exec.holder_pins.clone();
        let mut selectors: Vec<Selector> = Vec::new();
        let mut node = Some(root);
        while let Some(c) = node {
            selectors.extend(c.args.iter().filter_map(|a| match &a.value {
                Arg::ScoreHolder(horizon_client::command::args::ScoreHolderArg::Selector(s))
                | Arg::Entity(s) => Some(s.clone()),
                _ => None,
            }));
            node = c.child.as_deref();
        }
        for s in selectors {
            if out.iter().any(|(p, _)| *p == s) {
                continue;
            }
            let p = self.source_position();
            let origin = [0, 1, 2].map(|i| s.pos[i].unwrap_or(p[i]));
            let roster = |g: &Self| {
                g.roster_candidates(&s, origin)
                    .into_iter()
                    .map(|(u, n, _)| (u, n))
                    .collect::<Vec<_>>()
            };
            let mut holders = Vec::new();
            if picks_players_by_place(&s) {
                let names = roster(self);
                for uuid in self.pinned(&s).unwrap_or_else(|| self.pick_players(&s)) {
                    if let Some(h) = self.target_by_uuid(uuid).and_then(|t| self.holder_for(t)) {
                        holders.push(h);
                    } else if let Some((_, n)) = names.iter().find(|(u, _)| *u == uuid) {
                        holders.push(Holder::named(n));
                    }
                }
            } else {
                for t in self.select(&s) {
                    holders.extend(self.holder_for(t));
                }
                let unbounded = Selector {
                    limit: usize::MAX,
                    sort: Sort::Arbitrary,
                    ..s.clone()
                };
                if !s.is_self()
                    && s.limit == usize::MAX
                    && picks_players_by_place(&Selector {
                        limit: 1,
                        ..unbounded
                    })
                {
                    holders.extend(roster(self).into_iter().map(|(_, n)| Holder::named(&n)));
                }
            }
            out.push((s, holders));
        }
        out
    }

    /// The score holders found for the selector `s` where the command running here was typed (`holder_pins`).
    pub(in crate::game) fn pinned_holders(&self, s: &Selector) -> Option<Vec<Holder>> {
        self.exec
            .holder_pins
            .iter()
            .find(|(p, _)| p == s)
            .map(|(_, h)| h.clone())
    }

    /// The players picked for the selector `s` of the command running (`pin_picks`).
    pub(in crate::game) fn pinned(&self, s: &Selector) -> Option<Vec<u128>> {
        self.exec
            .pins
            .iter()
            .rev()
            .find(|(p, _)| p == s)
            .map(|(_, u)| u.clone())
    }

    /// The UUID of a player target of this game.
    fn pick_uuid(&self, t: super::Target) -> Option<u128> {
        match t {
            super::Target::Guest(conn) => self
                .lan
                .as_ref()?
                .hub
                .guests
                .iter()
                .find(|g| g.conn == conn)
                .map(|g| g.uuid),
            super::Target::Player => {
                let [a, b, c, d] = self.acting_uuid().map(|w| u128::from(w as u32));
                Some(a << 96 | b << 64 | c << 32 | d)
            }
            _ => None,
        }
    }

    /// Sends the command to the regions `plan` names. What they answer is kept for the code that ran the
    /// command (`take_scattered`).
    pub(in crate::game) fn scatter_out(&mut self, plan: Plan, root: &Context, ctx: &Context) {
        self.send_out(plan, false, false, root, ctx);
    }

    /// Gives the rest of an `execute` chain, from its test `c` on, to the game `home` that holds what the test
    /// reads: it runs there as its sender, with the source now in place.
    pub(in crate::game) fn route_test_out(&mut self, home: RegionId, c: &Context) {
        self.send_out(Plan::Games(vec![home]), true, true, c, c.last_child());
        self.regions.routed_away = true;
    }

    /// Where the `execute` test `c` (`if`, `unless`) has to run with the source now in place, when it is not
    /// this game: the region that owns the blocks it reads (`block`, `blocks`, `biome`, `loaded`, `data block`),
    /// or the server thread's game for a stopwatch. A score or storage is read here, from the region's copy of the
    /// global tick's (global_scores.rs). An area two games share is refused.
    pub(in crate::game) fn test_home(&self, c: &Context) -> R<Option<RegionId>> {
        if !self.other_games()
            || !self.may_send_on()
            || self.exec.in_scatter
            || self
                .regions
                .remote_source
                .as_ref()
                .is_some_and(|s| s.hops >= 2)
        {
            return Ok(None);
        }
        let here = self.queue_id();
        let dim = self.source_dim();
        let mut owners = Vec::new();
        if c.has("score") || (c.has("data") && c.has("storage")) {
            return Ok(None);
        } else if c.has("stopwatch") {
            owners.push(SERVER);
        } else if c.has("blocks") {
            let (Some(a), Some(b), Some(d)) = (
                self.block_of(c, "start"),
                self.block_of(c, "end"),
                self.block_of(c, "destination"),
            ) else {
                return Ok(None);
            };
            let far = [0, 1, 2].map(|i| d[i] + (b[i] - a[i]).abs());
            owners = self.owners_of_box(dim, a, b);
            for o in self.owners_of_box(dim, d, far) {
                if !owners.contains(&o) {
                    owners.push(o);
                }
            }
        } else if c.has("block") || c.has("biome") || c.has("loaded") || c.has("data") {
            let name = if c.has("data") { "sourcePos" } else { "pos" };
            let Some(p) = self.block_of(c, name) else {
                return Ok(None);
            };
            owners = self.owners_of_box(dim, p, p);
        }
        match owners[..] {
            [] => Ok(None),
            [one] => Ok((one != here).then_some(one)),
            _ => Err(err("argument.pos.unloaded", &[])),
        }
    }

    /// Gives the whole command to the game `home` (a region's, or the server thread's): it runs there alone, as
    /// its sender, and answers as a region that ran a forwarded command does.
    pub(in crate::game) fn route_out(&mut self, home: RegionId, root: &Context, ctx: &Context) {
        self.send_out(Plan::Games(vec![home]), true, false, root, ctx);
        self.regions.routed_away = true;
    }

    /// The sender of the command running here, as another game runs it: with the source now in place.
    fn sender(&self, routed: bool) -> RemoteSource {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let hops = self.regions.remote_source.as_ref().map_or(0, |s| s.hops);
        match self.regions.remote_source.clone() {
            // A command given on keeps the name and connection of whoever typed it.
            Some(mut first) => {
                first.pos = source.pos;
                first.rot = source.rot;
                first.level = source.level;
                first.dim = source.dimension;
                first.silent = source.silent;
                first.permission = self.ui.registries.permission;
                first.routed = routed;
                first.hops = hops + u8::from(routed);
                first
            }
            None => RemoteSource {
                name: self
                    .lan_acting
                    .is_some()
                    .then(|| self.source_display_name().plain()),
                conn: self.lan_acting,
                permission: self.ui.registries.permission,
                pos: source.pos,
                rot: source.rot,
                level: source.level,
                dim: source.dimension,
                silent: source.silent,
                routed,
                hops: u8::from(routed),
            },
        }
    }

    fn send_out(
        &mut self,
        plan: Plan,
        routed: bool,
        from_test: bool,
        root: &Context,
        ctx: &Context,
    ) {
        let tasks = Arc::clone(&self.regions.tasks);
        let origin = self.queue_id();
        let src = self.sender(routed);
        let ids = match &plan {
            Plan::Entity(_) | Plan::Players(_) => Vec::new(),
            Plan::All => {
                let mut ids = tasks.live();
                ids.push(SERVER);
                ids
            }
            Plan::Games(ids) => ids.clone(),
        };
        let mut ids: Vec<RegionId> = ids.into_iter().filter(|id| *id != origin).collect();
        ids.sort_unstable();
        ids.dedup();
        let part = Arc::new(Part {
            id: tasks.next_scatter(),
            root: root.clone(),
            ctx: ctx.clone(),
            src,
            spread: tasks.spread(origin, ids.clone()),
            pins: self.exec.pins.clone(),
            sums: !routed && self.scatter_sums(root),
            from_test,
            holders: if routed {
                self.holder_pins(root)
            } else {
                self.exec.holder_pins.clone()
            },
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let owed = match plan {
            Plan::Entity(uuid) => {
                send_to_player(&tasks, uuid, &part, &tx);
                1
            }
            Plan::Players(uuids) => {
                for &uuid in &uuids {
                    send_to_player(&tasks, uuid, &part, &tx);
                }
                uuids.len()
            }
            Plan::All | Plan::Games(_) => {
                for &id in &ids {
                    let (part, answer) = (Arc::clone(&part), tx.clone());
                    tasks.region(id, move |region| region.run_scatter_part(&part, answer));
                }
                ids.len()
            }
        };
        if owed > 0 {
            self.regions.scatter_rx.push((rx, owed));
        }
    }

    /// What the command that just ran here sent to other regions and waits for.
    pub(in crate::game) fn take_scattered(
        &mut self,
    ) -> Vec<(std::sync::mpsc::Receiver<Outcome>, usize)> {
        std::mem::take(&mut self.regions.scatter_rx)
    }

    /// Runs a command another region sent, as its sender, at the start of this game's tick, and answers what it
    /// did. The command finds targets among what this game holds, in its own level.
    pub(in crate::game) fn run_scatter_part(&mut self, part: &Part, answer: Sender<Outcome>) {
        // Merged regions hand their queued tasks to the survivor, which may have the command already.
        if self.regions.ran_scatters.contains(&part.id) {
            let _ = answer.send(Outcome::default());
            return;
        }
        self.note_ran_scatter(part.id);
        part.spread.ran_in(self.queue_id());
        let src = &part.src;
        // The server's game holds every level (a region's, its own): it puts the command's in place.
        let dimension = if self.regions.link.is_none() {
            src.dim
        } else {
            self.dim
        };
        let source = super::execute::Source {
            entity: None,
            pos: src.pos,
            rot: src.rot,
            eyes: false,
            silent: src.silent,
            store: None,
            dimension,
            origin_dimension: dimension,
            origin_player: false,
            level: src.level,
            block: None,
            cart: None,
            block_name: None,
        };
        let outer_capture = self.chat_capture.replace(Vec::new());
        let outer_source = self.regions.remote_source.replace(src.clone());
        let outer_scattered = std::mem::take(&mut self.regions.scatter_rx);
        let outer_routed = std::mem::take(&mut self.regions.routed_away);
        let permission = std::mem::replace(&mut self.ui.registries.permission, src.permission);
        let result: R<i32> = self.with_command_frame(|game| {
            game.exec.pins = part.pins.clone();
            game.exec.holder_pins = part.holders.clone();
            game.exec.stores_elsewhere = part.sums;
            game.with_source(source, |game| {
                if part.from_test {
                    game.run_execute(&part.root)
                } else {
                    game.run_chain(&part.root, &part.ctx)
                }
            })
        });
        let routed_on = std::mem::replace(&mut self.regions.routed_away, outer_routed);
        let ok = result.is_ok() && !routed_on;
        let value = *result.as_ref().unwrap_or(&0);
        if let Err(e) = result {
            self.command_failure(e.message);
        }
        self.ui.registries.permission = permission;
        self.regions.remote_source = outer_source;
        // What it sent on (a routed command reaching players in regions): the sender waits for those too.
        let more = std::mem::replace(&mut self.regions.scatter_rx, outer_scattered);
        let lines = std::mem::replace(&mut self.chat_capture, outer_capture).unwrap_or_default();
        if let Some(host) = self.lan.as_mut() {
            host.hub.sync_all_effects();
        }
        self.announce_guest_advancements();
        self.send_admin_feedback(src.conn);
        let _ = answer.send(Outcome {
            ok,
            lines,
            result: value,
            more,
        });
    }

    /// Notes that this game ran the command `id` for another game.
    pub(in crate::game) fn note_ran_scatter(&mut self, id: u64) {
        if self.regions.ran_scatters.contains(&id) {
            return;
        }
        self.regions.ran_scatters.push_back(id);
        if self.regions.ran_scatters.len() > 64 {
            self.regions.ran_scatters.pop_front();
        }
    }

    /// The name a command run for another region is from, when it has no entity of its own here.
    pub(super) fn remote_source_name(&self) -> Option<Text> {
        self.regions.remote_source.as_ref().map(|s| {
            s.name
                .clone()
                .map_or_else(|| self.server_name(), Text::literal)
        })
    }
}

/// Server ticks a command waits for every game's candidates for its picks before it runs with those that came.
const PICK_TICKS: u64 = 20;

/// What a selector picked among every game's entities is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickUse {
    /// The targets the command finds (`pins`).
    Targets,
    /// The score holders a test reads (`holder_pins`).
    Holders,
}

/// One entity a game holds that passes a selector: its UUID, place and score holder name.
type Candidate = (u128, [f64; 3], Option<String>);

/// A command that waits for every game's candidates for its picks (`ask_picks`).
pub(in crate::game) struct PendingPick {
    root: Context,
    ctx: Context,
    src: RemoteSource,
    picks: Vec<(Selector, PickUse)>,
    rx: std::sync::mpsc::Receiver<Vec<Vec<Candidate>>>,
    owed: usize,
    got: Vec<Vec<Vec<Candidate>>>,
    since: u64,
    /// Where what the command does, once it runs, is told: the code that ran it holds the command for it.
    answer: Sender<Outcome>,
}

/// A selector that picks a few (`@n`, `@p`, `@r`, `limit=`, `sort=`) whose candidates may be in other games and
/// that the shared roster cannot pick (`pin_picks`): entities, or players with a filter it cannot check (`tag=`,
/// `scores=`, `team=`, `gamemode=`...).
fn picks_from_every_game(s: &Selector) -> bool {
    !s.is_self()
        && s.player_name.is_none()
        && s.uuid.is_none()
        && s.token.is_none()
        && (s.limit != usize::MAX || !matches!(s.sort, Sort::Arbitrary))
        && !picks_players_by_place(s)
}

/// The leading tests of an `execute` chain (`if`/`unless` before any modifier but `store`, run from the source
/// as typed) whose selectors look beyond this game: `entity` counts every game's matches, and `score` reads the
/// holders every game finds.
fn leading_test_selectors(root: &Context) -> Vec<(Selector, PickUse)> {
    let mut out = Vec::new();
    if root.literals.first().map(String::as_str) != Some("execute") {
        return out;
    }
    let mut c = Some(root);
    while let Some(n) = c {
        let word = n
            .literals
            .iter()
            .map(String::as_str)
            .find(|w| *w != "execute")
            .unwrap_or("");
        if word == "store" {
            c = n.child.as_deref();
            continue;
        }
        if !matches!(word, "if" | "unless") {
            break;
        }
        if n.has("entity") {
            if let Some(Arg::Entity(s)) = n.get("entities")
                && !s.is_self()
            {
                out.push((s.clone(), PickUse::Targets));
            }
        } else if n.has("score") {
            for name in ["target", "source"] {
                if let Some(Arg::ScoreHolder(
                    horizon_client::command::args::ScoreHolderArg::Selector(s),
                )) = n.get(name)
                    && !s.is_self()
                {
                    out.push((s.clone(), PickUse::Holders));
                }
            }
        }
        c = n.child.as_deref();
    }
    out
}

/// Sorts and cuts every game's candidates for `s` as `EntitySelector.findEntities` does its own: by distance
/// from `origin` (`random` with `random`), then the first `limit`. The same entity found twice (it crossed
/// between two games as they answered) counts once.
fn pick_among(
    s: &Selector,
    origin: [f64; 3],
    found: Vec<Candidate>,
    random: &mut impl RandomSource,
) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    let mut found: Vec<Candidate> = found.into_iter().filter(|c| seen.insert(c.0)).collect();
    let d2 = |at: &[f64; 3]| -> f64 { (0..3).map(|i| (at[i] - origin[i]).powi(2)).sum() };
    match s.sort {
        Sort::Nearest => found.sort_by(|a, b| d2(&a.1).total_cmp(&d2(&b.1))),
        Sort::Furthest => found.sort_by(|a, b| d2(&b.1).total_cmp(&d2(&a.1))),
        Sort::Random => {
            for i in (1..found.len()).rev() {
                let j = random.next_int_bound(i as i32 + 1).unwrap_or(0) as usize;
                found.swap(i, j);
            }
        }
        Sort::Arbitrary => {}
    }
    found.truncate(s.limit.max(1));
    found
}

impl Game<'_> {
    /// The selectors of the command `root`/`ctx` that have to pick among every game's entities at once and are
    /// not picked yet: a pick the roster cannot make among the targets the command is sent to, and the
    /// selectors of the `execute` chain's leading tests.
    fn unpicked(&self, root: &Context, ctx: &Context) -> Vec<(Selector, PickUse)> {
        if !self.other_games() || !self.may_send_on() || self.exec.in_scatter {
            return Vec::new();
        }
        let mut out: Vec<(Selector, PickUse)> = Vec::new();
        // An `execute` fork after other modifiers would pick from a place this game has not reached yet, as in
        // `pin_picks`.
        let first = root
            .literals
            .iter()
            .map(String::as_str)
            .find(|w| *w != "execute");
        if root.literals.first().map(String::as_str) != Some("execute")
            || matches!(first, Some("as" | "at"))
        {
            out.extend(
                plan_selectors(root, ctx)
                    .into_iter()
                    .filter(|s| picks_from_every_game(s))
                    .map(|s| (s.clone(), PickUse::Targets)),
            );
        }
        out.extend(leading_test_selectors(root));
        out.retain(|(s, use_)| match use_ {
            PickUse::Targets => self.pinned(s).is_none(),
            PickUse::Holders => self.pinned_holders(s).is_none(),
        });
        out.dedup();
        out
    }

    /// Asks every other game for its candidates for the picks the command `root`/`ctx` makes among every game's
    /// entities, and holds the command until they answer (`run_answered_picks`): then it runs here, as its sender,
    /// with the picks made among all of them. True when it is held: the sender is told what it does then.
    pub(in crate::game) fn ask_picks(&mut self, root: &Context, ctx: &Context) -> bool {
        let picks = self.unpicked(root, ctx);
        if picks.is_empty() {
            return false;
        }
        let tasks = Arc::clone(&self.regions.tasks);
        let here = self.queue_id();
        let src = self.sender(true);
        let mut ids = tasks.live();
        ids.push(SERVER);
        ids.retain(|id| *id != here);
        ids.sort_unstable();
        ids.dedup();
        let (tx, rx) = std::sync::mpsc::channel();
        for &id in &ids {
            let (tx, picks, src) = (tx.clone(), picks.clone(), src.clone());
            tasks.region(id, move |g| {
                let _ = tx.send(g.candidates(&picks, &src));
            });
        }
        let (answer, told) = std::sync::mpsc::channel();
        self.regions.picks.push(PendingPick {
            root: root.clone(),
            ctx: ctx.clone(),
            src,
            picks,
            rx,
            owed: ids.len(),
            got: Vec::new(),
            since: tasks.now(),
            answer,
        });
        self.regions.scatter_rx.push((told, 1));
        self.regions.routed_away = true;
        true
    }

    /// The entities this game holds that pass each of `picks`, from the place `src` names, in the order this
    /// game finds them. A region of another level has none for a selector bound to the source's level.
    fn candidates(
        &mut self,
        picks: &[(Selector, PickUse)],
        src: &RemoteSource,
    ) -> Vec<Vec<Candidate>> {
        let region = self.regions.link.is_some();
        let source = super::execute::Source {
            entity: None,
            pos: src.pos,
            rot: src.rot,
            eyes: false,
            silent: true,
            store: None,
            dimension: if region { self.dim } else { src.dim },
            origin_dimension: if region { self.dim } else { src.dim },
            origin_player: false,
            level: src.level,
            block: None,
            cart: None,
            block_name: None,
        };
        self.with_command_frame(|game| {
            game.with_source(source, |game| {
                picks
                    .iter()
                    .map(|(s, _)| {
                        if region && s.world_limited() && game.dim != src.dim {
                            return Vec::new();
                        }
                        let every = Selector {
                            limit: usize::MAX,
                            sort: Sort::Arbitrary,
                            ..s.clone()
                        };
                        game.select(&every)
                            .into_iter()
                            .filter_map(|t| {
                                let at = game.target_position(t)?;
                                let name = game.holder_name(t);
                                let uuid = game.pick_uuid(t).or_else(|| {
                                    let w = horizon_client::save::uuid_from_text(name.as_deref()?)?;
                                    Some(
                                        w.iter()
                                            .fold(0u128, |u, &x| u << 32 | u128::from(x as u32)),
                                    )
                                })?;
                                Some((uuid, at, name))
                            })
                            .collect()
                    })
                    .collect()
            })
        })
    }

    /// Runs the held commands whose picks every game has answered (or that waited long enough): the picks are
    /// made among this game's candidates and every answer, and the command runs here as its sender with them.
    pub(in crate::game) fn run_answered_picks(&mut self) {
        if self.regions.picks.is_empty() {
            return;
        }
        let now = self.regions.tasks.now();
        let mut due = Vec::new();
        for mut p in std::mem::take(&mut self.regions.picks) {
            while let Ok(found) = p.rx.try_recv() {
                p.got.push(found);
            }
            if p.got.len() >= p.owed || now.saturating_sub(p.since) >= PICK_TICKS {
                due.push(p);
            } else {
                self.regions.picks.push(p);
            }
        }
        for p in due {
            self.run_picked(p);
        }
    }

    fn run_picked(&mut self, p: PendingPick) {
        let mut found = self.candidates(&p.picks, &p.src);
        for answer in p.got {
            for (mine, theirs) in found.iter_mut().zip(answer) {
                mine.extend(theirs);
            }
        }
        let (mut pins, mut holders) = (Vec::new(), Vec::new());
        for ((s, use_), found) in p.picks.iter().zip(found) {
            let origin = [0, 1, 2].map(|i| s.pos[i].unwrap_or(p.src.pos[i]));
            let picked = pick_among(s, origin, found, &mut self.world.random);
            match use_ {
                PickUse::Targets => pins.push((s.clone(), picked.iter().map(|c| c.0).collect())),
                PickUse::Holders => holders.push((
                    s.clone(),
                    picked
                        .iter()
                        .filter_map(|c| c.2.as_deref().map(Holder::named))
                        .collect(),
                )),
            }
        }
        let tasks = Arc::clone(&self.regions.tasks);
        let part = Part {
            id: tasks.next_scatter(),
            root: p.root,
            ctx: p.ctx,
            src: p.src,
            spread: tasks.spread(self.queue_id(), Vec::new()),
            pins,
            holders,
            sums: false,
            from_test: false,
        };
        self.run_scatter_part(&part, p.answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_join_players_games_join_games_and_anything_else_is_everyone() {
        assert_eq!(combine([]), None);
        assert_eq!(combine([Plan::Entity(7)]), Some(Plan::Entity(7)));
        assert_eq!(
            combine([Plan::Entity(7), Plan::Entity(7)]),
            Some(Plan::Entity(7))
        );
        assert_eq!(
            combine([Plan::Entity(8), Plan::Entity(7), Plan::Players(vec![9, 8])]),
            Some(Plan::Players(vec![7, 8, 9]))
        );
        assert_eq!(
            combine([Plan::Games(vec![2]), Plan::Games(vec![1, 2])]),
            Some(Plan::Games(vec![1, 2]))
        );
        assert_eq!(
            combine([Plan::Entity(7), Plan::Games(vec![1])]),
            Some(Plan::All)
        );
        assert_eq!(combine([Plan::Entity(7), Plan::All]), Some(Plan::All));
    }

    #[test]
    fn only_commands_that_act_on_the_targets_they_find_are_forwarded() {
        for id in [
            "give",
            "kill",
            "effect.give",
            "effect.clear",
            "data.get",
            "tag.add",
            "teleport.targets.location",
            "msg",
            "function",
        ] {
            assert!(effect_on_targets(id), "{id}");
        }
        // The teleport to a player asks that player's place (it never runs in two regions); the rest name
        // blocks, a region's own state or the scoreboard.
        for id in [
            "teleport.targets.destination",
            "teleport.destination",
            "setblock",
            "fill",
            "scoreboard.players.add",
            "team.join",
            "bossbar.set",
            "stop",
        ] {
            assert!(!effect_on_targets(id), "{id}");
        }
    }
}
