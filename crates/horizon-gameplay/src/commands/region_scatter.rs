//! Routing, selector planning, and multi-region picking for commands across regions
//! (`docs/hosting.md`, "Commands across regions").

use super::host::{CommandHost, R};
use crate::dim::Dim;
use horizon_client::{
    command::{
        Arg, Context,
        args::{Coordinates, ScoreHolderArg, Selector, Sort},
    },
    scoreboard_cmd::Holder,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};

/// A region's queue id; `0` is the server thread's game.
pub type RegionId = u64;

/// The server thread's queue id.
pub const SERVER: RegionId = 0;

/// Where a command with selectors that may find targets elsewhere goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// To the region that holds this player (they are not in this game).
    Entity(u128),
    /// To the regions that hold these players, each as [`Plan::Entity`].
    Players(Vec<u128>),
    /// To every other region and the server thread's game.
    All,
    /// To these games: the owners of the ground a selector's volume covers.
    Games(Vec<RegionId>),
}

/// What a selector picked among every game's entities is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickUse {
    /// The targets the command finds (`pins`).
    Targets,
    /// The score holders a test reads (`holder_pins`).
    Holders,
}

/// One entity a game holds that passes a selector: its UUID, place and score holder name.
pub type Candidate = (u128, [f64; 3], Option<String>);

/// A player of another region read from the shared roster.
#[derive(Clone, Debug)]
pub struct RosterPlayer {
    pub uuid: u128,
    pub dimension: String,
    pub name: String,
    pub position: [f64; 3],
}

/// What multi-region command planning and picking need from the game.
pub trait RegionScatterHost: CommandHost {
    /// Whether another game may hold what a selector looks for.
    fn other_games(&self) -> bool;
    /// This game's queue: its region's, or [`SERVER`].
    fn queue_id(&self) -> RegionId;
    /// The level the running command's source is in.
    fn source_dim(&self) -> Dim;
    /// The command source's position.
    fn source_position(&self) -> [f64; 3];
    /// Resolves `Coordinates` against the command source.
    fn resolve_coords(&self, c: &Coordinates) -> [f64; 3];
    /// The game owning chunk `(cx, cz)` in `dim`.
    fn chunk_owner(&self, dim: Dim, chunk: (i32, i32)) -> RegionId;
    /// The live region ids (excluding [`SERVER`]).
    fn live_regions(&self) -> Vec<RegionId>;
    /// Whether this game may forward commands to other games.
    fn may_send_on(&self) -> bool;
    /// Whether a scatter run is already in progress.
    fn in_scatter(&self) -> bool;
    /// How many hops the current remote command has already taken.
    fn remote_hops(&self) -> u8;
    /// Whether the shared roster contains players in other regions.
    fn has_roster_others(&self) -> bool;
    /// Snapshot of players in other regions from the shared roster.
    fn roster_others(&self) -> Vec<RosterPlayer>;
    /// The players already picked for `s` (`pins`).
    fn pinned(&self, s: &Selector) -> Option<Vec<u128>>;
    /// The score holders already found for `s` (`holder_pins`).
    fn pinned_holders(&self, s: &Selector) -> Option<Vec<Holder>>;
    /// Records picked player UUIDs for `s`.
    fn push_pin(&mut self, s: Selector, uuids: Vec<u128>);
    /// Existing pinned score holders (`exec.holder_pins`).
    fn existing_holder_pins(&self) -> Vec<(Selector, Vec<Holder>)>;
    /// Whether this game currently holds an entity with `uuid`.
    fn has_target_uuid(&self, uuid: u128) -> bool;
    /// Whether this game currently holds a player named `name`.
    fn has_named_player(&self, name: &str) -> bool;
    /// UUID of a player in another region matching `s`, if any.
    fn remote_player_uuid(&self, s: &Selector) -> Option<u128>;
    /// Selects local player targets matching `s`, returning `(uuid, position)` for each.
    fn select_player_positions(&mut self, s: &Selector) -> Vec<(u128, [f64; 3])>;
    /// Selects local entities matching `s`, returning their scoreboard holders.
    fn select_holders(&mut self, s: &Selector) -> Vec<Holder>;
    /// Scoreboard holder for a local entity with `uuid`, if present in this game.
    fn holder_for_uuid(&mut self, uuid: u128) -> Option<Holder>;
    /// `Level.random.nextInt(bound)`.
    fn random_next_int_bound(&mut self, bound: i32) -> i32;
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

/// `EntitySelectorParser.createAabb`, moved by the selector origin.
fn selector_box(origin: [f64; 3], delta: [f64; 3]) -> Aabb {
    let lo: [f64; 3] = std::array::from_fn(|i| origin[i] + delta[i].min(0.0));
    let hi: [f64; 3] = std::array::from_fn(|i| origin[i] + (delta[i].max(0.0) + 1.0));
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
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
        id if id.starts_with("test.") => Runs::Here,
        _ => Runs::Server,
    }
}

/// The commands whose effects are on the entities their selectors find, and nothing else: they may be sent to
/// the regions that hold the targets. (`function` is here for `execute as @a run function`: its lines run in each
/// region for its own entities.)
pub fn effect_on_targets(id: &str) -> bool {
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

/// The players a plan sends a command to, one by one (`None`: it goes to games, not players).
fn players_of(p: &Plan) -> Option<Vec<u128>> {
    match p {
        Plan::Entity(u) => Some(vec![*u]),
        Plan::Players(u) => Some(u.clone()),
        Plan::All | Plan::Games(_) => None,
    }
}

/// Joins what each selector of a command asks for: the players or the games all of them name, else every
/// region.
pub fn combine(plans: impl IntoIterator<Item = Plan>) -> Option<Plan> {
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
pub fn plan_selectors<'c>(root: &'c Context, ctx: &'c Context) -> Vec<&'c Selector> {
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

/// Those of [`plan_selectors`] whose entities the command works on, and not those it only reads from
/// (`item replace entity @a weapon from entity <source>`, `teleport @a <pos> facing entity <facingEntity>`).
pub fn target_selectors<'c>(root: &'c Context, ctx: &'c Context) -> Vec<&'c Selector> {
    let read = |s: &&Selector| {
        (ctx.args.iter()).any(|a| {
            matches!(a.name.as_str(), "source" | "facingEntity")
                && matches!(&a.value, Arg::Entity(from) if std::ptr::eq(from, *s))
        })
    };
    let mut all = plan_selectors(root, ctx);
    all.retain(|s| !read(s));
    all
}

/// The level an `execute` names before its first fork, where the selectors of [`plan_selectors`] then look
/// (`execute in <level> as @a[distance=..]`). None if that is the sender's own.
pub fn selector_level(root: &Context) -> Option<Dim> {
    let mut level = None;
    if root.literals.first().map(String::as_str) != Some("execute") {
        return level;
    }
    let mut next = Some(root);
    while let Some(c) = next {
        match c
            .literals
            .iter()
            .map(String::as_str)
            .find(|w| *w != "execute")
        {
            Some("as" | "at") => break,
            Some("in") => level = level_arg(c, "dimension").or(level),
            _ => {}
        }
        next = c.child.as_deref();
    }
    level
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

/// The games that own the chunks from `a` to `b` (block corners, any order) of the level `dim`.
fn owners_of_box(
    host: &dyn RegionScatterHost,
    dim: Dim,
    a: [i32; 3],
    b: [i32; 3],
) -> Vec<RegionId> {
    let (x0, x1) = ((a[0].min(b[0])) >> 4, (a[0].max(b[0])) >> 4);
    let (z0, z1) = ((a[2].min(b[2])) >> 4, (a[2].max(b[2])) >> 4);
    let mut owners: Vec<RegionId> = Vec::new();
    for x in x0..=x1 {
        for z in z0..=z1 {
            let o = host.chunk_owner(dim, (x, z));
            if !owners.contains(&o) {
                owners.push(o);
            }
        }
    }
    owners
}

/// The block a `Coords` argument names from the source in place; `None` if omitted.
fn block_of(host: &dyn RegionScatterHost, ctx: &Context, name: &str) -> Option<[i32; 3]> {
    match ctx.get(name) {
        Some(Arg::Coords(c)) => Some(host.resolve_coords(c).map(|v| v.floor() as i32)),
        _ => None,
    }
}

/// The level an argument (of `clone`, or `execute in`) names.
fn level_arg(ctx: &Context, name: &str) -> Option<Dim> {
    match ctx.get(name) {
        Some(Arg::Resource(id)) => Some(Dim::from_id(id)),
        _ => None,
    }
}

/// Where the leaf command `ctx` has to run, with the source now in place, when it is not this game: the
/// region that owns the blocks it works on, or the server thread's game for what only that one keeps. `None`
/// runs it here. An area that more than one game owns (two regions, or a region and the ground none owns) is
/// refused as vanilla refuses an area that is not all loaded: no one game holds all of it.
pub fn command_home(
    host: &dyn RegionScatterHost,
    root: &Context,
    ctx: &Context,
) -> R<Option<RegionId>> {
    if !host.other_games()
        || matches!(
            root.literals.first().map(String::as_str),
            Some("execute" | "return")
        )
    {
        return Ok(None);
    }
    if host.remote_hops() >= 2 {
        return Ok(None);
    }
    let here = host.queue_id();
    let id = ctx.command.unwrap_or("");
    let home = match runs_at(id, ctx) {
        Runs::Here => return Ok(None),
        Runs::Server => SERVER,
        Runs::At { points, boxes } => {
            let dim = host.source_dim();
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
                if let (Some(a), Some(b)) = (block_of(host, ctx, a), block_of(host, ctx, b)) {
                    named = true;
                    let (from, to) = if id == "clone" {
                        (
                            level_arg(ctx, "sourceDimension").unwrap_or(dim),
                            level_arg(ctx, "targetDimension").unwrap_or(dim),
                        )
                    } else {
                        (dim, dim)
                    };
                    add(owners_of_box(host, from, a, b));
                    if id == "clone"
                        && let Some(d) = block_of(host, ctx, "destination")
                    {
                        let far = [0, 1, 2].map(|i| d[i] + (b[i] - a[i]).abs());
                        add(owners_of_box(host, to, d, far));
                    }
                }
            }
            if id != "clone" {
                for name in points {
                    if let Some(p) = block_of(host, ctx, name) {
                        named = true;
                        add(owners_of_box(host, dim, p, p));
                    }
                }
            }
            if !named {
                // `summon zombie`, `particle flame`: at the source's own place.
                let p = host.source_position().map(|v| v.floor() as i32);
                add(owners_of_box(host, dim, p, p));
            }
            match owners[..] {
                [one] => one,
                [] => return Ok(None),
                _ => return Err(host.error("argument.pos.unloaded", &[])),
            }
        }
    };
    Ok((home != here).then_some(home))
}

/// Where a selector looks beyond this game, if it does: a named player in another region, `@a` and `@e` that
/// no limit or sort narrows (every region; only those that own the ground of a volume or a distance it names).
fn far_selector(host: &dyn RegionScatterHost, s: &Selector) -> Option<Plan> {
    if s.is_self() {
        return None;
    }
    if let Some(uuids) = host.pinned(s) {
        let away: Vec<u128> = uuids
            .into_iter()
            .filter(|u| !host.has_target_uuid(*u))
            .collect();
        return combine(away.into_iter().map(Plan::Entity));
    }
    if let Some(name) = &s.player_name {
        if host.has_named_player(name) {
            return None;
        }
        return host.remote_player_uuid(s).map(Plan::Entity);
    }
    if let Some(uuid) = s.uuid {
        if host.has_target_uuid(uuid) {
            return None;
        }
        return Some(host.remote_player_uuid(s).map_or(Plan::All, Plan::Entity));
    }
    let unbounded =
        matches!(s.kind, 'a' | 'e') && s.limit == usize::MAX && matches!(s.sort, Sort::Arbitrary);
    if !unbounded {
        return None;
    }
    if !s.world_limited() {
        return Some(Plan::All);
    }
    // A volume (`dx`/`dy`/`dz`) or a largest distance: the owners of the ground it covers in the source's
    // level. Only a lower bound on the distance reaches anywhere.
    let p = host.source_position();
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
        let mut all = host.live_regions();
        all.push(SERVER);
        return Some(Plan::Games(all));
    };
    let owners = owners_of_box(
        host,
        host.source_dim(),
        lo.map(|v| v.floor() as i32),
        hi.map(|v| v.floor() as i32),
    );
    let here = host.queue_id();
    (owners.iter().any(|o| *o != here)).then_some(Plan::Games(owners))
}

/// Where the command `root`/`ctx` is also sent, `None` for a command that stays in this game. For an `execute`
/// it is its first fork on entities (`as`, `at`) that decides: every region runs the chain for the executors
/// it holds. A chain that tests (`if`, `unless`) before it forks, or that forks on `@s`, stays here, and so
/// does each line of a function until it reaches its own command. The host's source is the one that fork starts from.
pub fn scatter_plan(host: &dyn RegionScatterHost, root: &Context, ctx: &Context) -> Option<Plan> {
    if !host.other_games() || !host.may_send_on() || host.in_scatter() {
        return None;
    }
    combine(
        plan_selectors(root, ctx)
            .into_iter()
            .filter_map(|s| far_selector(host, s)),
    )
}

/// The selectors of the command `root`/`ctx` that pick a few players (`@p`, `@r`, `limit=`, `sort=`), picked
/// among the players of every region and level at once (where they stood at the end of their region's last
/// tick), as vanilla picks among all of a server's: the game that runs the command, and each it sends it to,
/// finds the picked players it holds. Only a selector whose filters the shared roster can answer (the place,
/// the level, the name) is picked so; one with any other filter (`tag=`, `scores=`, `gamemode=`...) picks
/// among this game's players alone.
pub fn pin_picks(host: &mut dyn RegionScatterHost, root: &Context, ctx: &Context) {
    if !host.other_games() || !host.may_send_on() || host.in_scatter() || !host.has_roster_others()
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
        .filter(|s| picks_players_by_place(s) && host.pinned(s).is_none())
        .cloned()
        .collect();
    for s in picks {
        let uuids = pick_players(host, &s);
        host.push_pin(s, uuids);
    }
}

/// The players `s` picks among this game's and every other region's (`EntitySelector.findPlayers`, sorted
/// and cut to its limit).
fn pick_players(host: &mut dyn RegionScatterHost, s: &Selector) -> Vec<u128> {
    let p = host.source_position();
    let origin = [0, 1, 2].map(|i| s.pos[i].unwrap_or(p[i]));
    let every = Selector {
        limit: usize::MAX,
        sort: Sort::Arbitrary,
        ..s.clone()
    };
    let mut found = host.select_player_positions(&every);
    for (uuid, _, at) in roster_candidates(host, s, origin) {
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
                let j = host.random_next_int_bound(i as i32 + 1) as usize;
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
fn roster_candidates(
    host: &dyn RegionScatterHost,
    s: &Selector,
    origin: [f64; 3],
) -> Vec<(u128, String, [f64; 3])> {
    let level = host.source_dim().id();
    let others = host.roster_others();
    let mut found = Vec::new();
    let area = s
        .delta
        .iter()
        .any(Option::is_some)
        .then(|| selector_box(origin, s.delta.map(|d| d.unwrap_or(0.0))));
    for e in others {
        if s.world_limited() && e.dimension != level {
            continue;
        }
        if s.names.iter().any(|(n, neg)| (*n == e.name) == *neg) {
            continue;
        }
        let at = e.position;
        if let Some(area) = area {
            // A standing player's box (`EntityType.PLAYER`'s 0.6 by 1.8).
            let body = Aabb::new(
                Vec3::new(at[0] - 0.3, at[1], at[2] - 0.3),
                Vec3::new(at[0] + 0.3, at[1] + 1.8, at[2] + 0.3),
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
        found.push((e.uuid, e.name, at));
    }
    found
}

/// The score holders the selectors of the command `root` find (each node of its chain), for one this game gives to another
/// or runs itself: `@s` and a pick are found here, `@a` and `@e` here and, for `@a` with no filter the roster
/// cannot check, among the players of every region too.
pub fn holder_pins(
    host: &mut dyn RegionScatterHost,
    root: &Context,
) -> Vec<(Selector, Vec<Holder>)> {
    let mut out = host.existing_holder_pins();
    let mut found_selectors: Vec<Selector> = Vec::new();
    let mut node = Some(root);
    while let Some(c) = node {
        found_selectors.extend(c.args.iter().filter_map(|a| match &a.value {
            Arg::ScoreHolder(ScoreHolderArg::Selector(s)) | Arg::Entity(s) => Some(s.clone()),
            _ => None,
        }));
        node = c.child.as_deref();
    }
    for s in found_selectors {
        if out.iter().any(|(p, _)| *p == s) {
            continue;
        }
        let p = host.source_position();
        let origin = [0, 1, 2].map(|i| s.pos[i].unwrap_or(p[i]));
        let roster = |h: &dyn RegionScatterHost| {
            roster_candidates(h, &s, origin)
                .into_iter()
                .map(|(u, n, _)| (u, n))
                .collect::<Vec<_>>()
        };
        let mut holders = Vec::new();
        if picks_players_by_place(&s) {
            let names = roster(host);
            for uuid in host.pinned(&s).unwrap_or_else(|| pick_players(host, &s)) {
                if let Some(h) = host.holder_for_uuid(uuid) {
                    holders.push(h);
                } else if let Some((_, n)) = names.iter().find(|(u, _)| *u == uuid) {
                    holders.push(Holder::named(n));
                }
            }
        } else {
            holders.extend(host.select_holders(&s));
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
                holders.extend(roster(host).into_iter().map(|(_, n)| Holder::named(&n)));
            }
        }
        out.push((s, holders));
    }
    out
}

/// Where the `execute` test `c` (`if`, `unless`) has to run with the source now in place, when it is not
/// this game: the region that owns the blocks it reads (`block`, `blocks`, `biome`, `loaded`, `data block`),
/// or the server thread's game for a stopwatch. A score or storage is read here, from the region's copy of the
/// global tick's (`global_scores.rs`). An area two games share is refused.
pub fn test_home(host: &dyn RegionScatterHost, c: &Context) -> R<Option<RegionId>> {
    if !host.other_games() || !host.may_send_on() || host.in_scatter() || host.remote_hops() >= 2 {
        return Ok(None);
    }
    let here = host.queue_id();
    let dim = host.source_dim();
    let mut owners = Vec::new();
    if c.has("score") || (c.has("data") && c.has("storage")) {
        return Ok(None);
    } else if c.has("stopwatch") {
        owners.push(SERVER);
    } else if c.has("blocks") {
        let (Some(a), Some(b), Some(d)) = (
            block_of(host, c, "start"),
            block_of(host, c, "end"),
            block_of(host, c, "destination"),
        ) else {
            return Ok(None);
        };
        let far = [0, 1, 2].map(|i| d[i] + (b[i] - a[i]).abs());
        owners = owners_of_box(host, dim, a, b);
        for o in owners_of_box(host, dim, d, far) {
            if !owners.contains(&o) {
                owners.push(o);
            }
        }
    } else if c.has("block") || c.has("biome") || c.has("loaded") || c.has("data") {
        let name = if c.has("data") { "sourcePos" } else { "pos" };
        let Some(p) = block_of(host, c, name) else {
            return Ok(None);
        };
        owners = owners_of_box(host, dim, p, p);
    }
    match owners[..] {
        [] => Ok(None),
        [one] => Ok((one != here).then_some(one)),
        _ => Err(host.error("argument.pos.unloaded", &[])),
    }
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
                if let Some(Arg::ScoreHolder(ScoreHolderArg::Selector(s))) = n.get(name)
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
pub fn pick_among(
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

/// The selectors of the command `root`/`ctx` that have to pick among every game's entities at once and are
/// not picked yet: a pick the roster cannot make among the targets the command is sent to, and the
/// selectors of the `execute` chain's leading tests.
pub fn unpicked(
    host: &dyn RegionScatterHost,
    root: &Context,
    ctx: &Context,
) -> Vec<(Selector, PickUse)> {
    if !host.other_games() || !host.may_send_on() || host.in_scatter() {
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
        PickUse::Targets => host.pinned(s).is_none(),
        PickUse::Holders => host.pinned_holders(s).is_none(),
    });
    out.dedup();
    out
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
