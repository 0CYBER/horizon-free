//! Commands across regions (docs/hosting.md, "Commands across regions").
//!
//! Routing, selector planning, and picking live in
//! [`horizon_gameplay::commands::region_scatter`]; this file owns task dispatch
//! and execution on `Game`.

use super::{Arg, Context, Dim, Game, R, Selector, Sort};
use crate::game::region_map::RegionId;
use crate::game::region_tasks::{Outcome, SERVER, Spread, Work};
use horizon_client::scoreboard_cmd::Holder;
use horizon_client::text::Text;
pub(in crate::game) use horizon_gameplay::commands::region_scatter::Plan;
use horizon_gameplay::commands::region_scatter::{Candidate, PickUse};
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Who typed a command that runs in another region: the name and permission it runs with, and where it was typed.
#[derive(Clone, Debug)]
pub(in crate::game) struct RemoteSource {
    /// The display name of the source (`/msg` is from them), None for the server.
    pub name: Option<String>,
    /// The connection of the player in the sender's hub: the operators' copy of the feedback skips them.
    pub conn: Option<u32>,
    /// The UUID of the player who typed it, with `name`: a forwarded `/msg`
    /// is asked of `whisper_recipient` in the region that holds its target,
    /// which may not hold the sender. None for the server.
    pub uuid: Option<u128>,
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
    /// The selectors that say so, for one that may be for players.
    selectors: Vec<Selector>,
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
    /// The level its selectors look in.
    level: Dim,
    /// It is for a place there: a region of another level has nothing to do with it.
    in_level: bool,
}

/// Whom a command from another game is for in this one, where some players have had it in another game.
#[derive(Clone, Debug)]
pub(in crate::game) struct Reach {
    /// The selectors that say where it was sent.
    pub selectors: Vec<Selector>,
    pub players: Vec<u128>,
    /// It is for what is no player too.
    pub entities: bool,
}

/// Sends `part` to the game that holds the player `uuid`; one that is gone answers that nothing ran.
fn send_to_player(
    tasks: &crate::game::region_tasks::Tasks,
    uuid: u128,
    part: &Arc<Part>,
    tx: &Sender<Outcome>,
    abandoned: Option<&std::sync::atomic::AtomicBool>,
) {
    let (part, answer, gone) = (Arc::clone(part), tx.clone(), tx.clone());
    tasks.entity(
        uuid,
        move |owner| owner.run_scatter_part(&part, None, answer),
        Some(Box::new(move |_| {
            let _ = gone.send(Outcome::default());
        })),
        abandoned,
    );
}

/// The selectors of the command that find what it works on, or those it reads from if it has no other. None if no
/// player can be among them.
fn player_selectors(root: &Context, ctx: &Context) -> Option<Vec<Selector>> {
    let player = |s: &Selector| {
        let listed = |(kind, not): &(String, bool)| *not || kind == "minecraft:player";
        !s.include_entities || s.types.is_empty() || s.types.iter().any(listed)
    };
    let all = horizon_gameplay::commands::region_scatter::plan_selectors(root, ctx);
    if !all.iter().any(|s| player(s)) {
        return None;
    }
    let targets = horizon_gameplay::commands::region_scatter::target_selectors(root, ctx);
    let some = if targets.is_empty() { all } else { targets };
    Some(some.into_iter().cloned().collect())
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

    /// Where the leaf command `ctx` has to run, with the source now in place, when it is not this game.
    pub(in crate::game) fn command_home(
        &self,
        root: &Context,
        ctx: &Context,
    ) -> R<Option<RegionId>> {
        horizon_gameplay::commands::region_scatter::command_home(self, root, ctx)
    }

    /// Where the command `root`/`ctx` is also sent, `None` for a command that stays in this game.
    pub(in crate::game) fn scatter_plan(&mut self, root: &Context, ctx: &Context) -> Option<Plan> {
        let from = match self.other_games() && !self.exec.in_scatter {
            true => self.fork_source(root),
            false => return None,
        };
        let outer = std::mem::replace(&mut self.command_source, from);
        let plan = horizon_gameplay::commands::region_scatter::scatter_plan(self, root, ctx);
        self.command_source = outer;
        plan
    }

    /// The selectors of the command `root`/`ctx` that pick a few players (`@p`, `@r`, `limit=`, `sort=`), picked
    /// among the players of every region and level at once.
    pub(in crate::game) fn pin_picks(&mut self, root: &Context, ctx: &Context) {
        horizon_gameplay::commands::region_scatter::pin_picks(self, root, ctx);
    }

    /// The score holders a scoreboard command run here finds, set for it to use ([`Self::pinned_holders`]) while
    /// it runs, the ones it replaces returned.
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
        let pins = horizon_gameplay::commands::region_scatter::holder_pins(self, root);
        Some(std::mem::replace(&mut self.exec.holder_pins, pins))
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
    pub(super) fn pick_uuid(&self, t: super::Target) -> Option<u128> {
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
    /// this game.
    #[inline(never)]
    pub(in crate::game) fn test_home(&self, c: &Context) -> R<Option<RegionId>> {
        horizon_gameplay::commands::region_scatter::test_home(self, c)
    }

    /// Gives the whole command to the game `home` (a region's, or the server thread's): it runs there alone, as
    /// its sender, and answers as a region that ran a forwarded command does.
    pub(in crate::game) fn route_out(&mut self, home: RegionId, root: &Context, ctx: &Context) {
        self.send_out(Plan::Games(vec![home]), true, false, root, ctx);
        self.regions.routed_away = true;
    }

    /// The sender of the command running here, as another game runs it: with the source now in place.
    fn sender(&mut self, routed: bool) -> RemoteSource {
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
                uuid: self.lan_acting.and_then(|conn| {
                    self.lan_acting_uuid.or_else(|| {
                        self.lan
                            .as_ref()
                            .and_then(|host| host.hub.guest(conn))
                            .map(|guest| guest.uuid)
                    })
                }),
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

    /// The players this game holds, without those who are still logging in: a command finds none of them.
    fn players_here(&self) -> impl Iterator<Item = u128> + '_ {
        let guests = (self.lan.iter()).flat_map(|host| host.hub.online_players());
        guests.map(|guest| guest.uuid)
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
        let to = match &plan {
            // Each one's task goes after them by itself.
            Plan::Entity(_) | Plan::Players(_) => Some(Vec::new()),
            Plan::All => None,
            Plan::Games(ids) => Some(ids.clone()),
        };
        let in_level = !routed && matches!(plan, Plan::Games(_));
        let spread = Arc::new(Spread::new(origin));
        let selectors = match routed {
            true => None,
            false => player_selectors(root, ctx),
        };
        let for_players = selectors.is_some();
        if for_players {
            let everybody = match (&to, self.lan.as_ref()) {
                (Some(ids), _) if ids.is_empty() => None,
                (_, host) => {
                    Some(host.map_or_else(Vec::new, |h| h.hub.lan.shared.roster_players()))
                }
            };
            spread.for_players(self.players_here().collect(), everybody);
        }
        let id = tasks.next_scatter();
        if !routed {
            // Merged with a game it goes to, this one has it already.
            self.note_ran_scatter(id);
        }
        let level =
            horizon_gameplay::commands::region_scatter::selector_level(root).unwrap_or(src.dim);
        let part = Arc::new(Part {
            id,
            selectors: selectors.unwrap_or_default(),
            root: root.clone(),
            ctx: ctx.clone(),
            src,
            spread,
            pins: self.exec.pins.clone(),
            sums: !routed && self.scatter_sums(root),
            from_test,
            level,
            in_level,
            holders: if routed {
                horizon_gameplay::commands::region_scatter::holder_pins(self, root)
            } else {
                self.exec.holder_pins.clone()
            },
        });
        // A routed one is for the game it is given to, and no other.
        if !routed {
            let again = Arc::downgrade(&part);
            part.spread.set_again(Box::new(move |player, made| {
                let part = again.upgrade()?;
                let (tx, rx) = std::sync::mpsc::channel();
                let work: Work = Box::new(move |game| match player {
                    Some(uuid) => game.run_scatter_after(&part, uuid, made, tx),
                    None => game.run_scatter_part(&part, Some(made), tx),
                });
                Some((work, rx))
            }));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let abandoned = self.regions.abandoned.as_deref();
        let ids = tasks.spread(&part.spread, to);
        // No game has these, and one that runs it may take them in after.
        if for_players {
            tasks.send_after(&tasks.on_the_way(), abandoned);
        }
        let owed = match plan {
            Plan::Entity(uuid) => {
                send_to_player(&tasks, uuid, &part, &tx, abandoned);
                1
            }
            Plan::Players(uuids) => {
                for &uuid in &uuids {
                    send_to_player(&tasks, uuid, &part, &tx, abandoned);
                }
                uuids.len()
            }
            Plan::All | Plan::Games(_) => {
                for &id in &ids {
                    let (part, answer) = (Arc::clone(&part), tx.clone());
                    tasks.region(
                        id,
                        move |region| region.run_scatter_part(&part, None, answer),
                        abandoned,
                    );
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
    /// `made`: which of the tasks made again it is, if it is one.
    pub(in crate::game) fn run_scatter_part(
        &mut self,
        part: &Part,
        made: Option<u64>,
        answer: Sender<Outcome>,
    ) {
        // The server's game, where it waited, has made a region of another level since.
        if part.in_level && self.regions.link.is_some() && self.dim != part.level {
            part.spread.ran_in(self.queue_id());
            let _ = answer.send(Outcome::default());
            return;
        }
        // Merged regions hand their queued tasks to the survivor, which may have the command already: then it is for
        // the players alone who came with them.
        let ran = self.regions.ran_scatters.contains(&part.id);
        let new = part.spread.reach(self.players_here(), ran);
        if ran && new.as_ref().is_none_or(Vec::is_empty) {
            let _ = answer.send(Outcome::default());
            return;
        }
        self.note_ran_scatter(part.id);
        part.spread.ran_in(self.queue_id());
        let all = !ran && (new.as_ref()).is_none_or(|new| new.len() == self.players_here().count());
        let reach = (!all).then(|| Reach {
            selectors: part.selectors.clone(),
            players: new.unwrap_or_default(),
            entities: !ran,
        });
        self.run_part(part, reach, made, answer);
    }

    /// Runs a command that went after the player `uuid`, for them alone.
    fn run_scatter_after(&mut self, part: &Part, uuid: u128, made: u64, answer: Sender<Outcome>) {
        // A region runs it in its own level: a place in another one means nothing there.
        if self.regions.link.is_some()
            && self.dim != part.level
            && part.selectors.iter().any(Selector::world_limited)
        {
            let _ = answer.send(Outcome::default());
            return;
        }
        let reach = Reach {
            selectors: part.selectors.clone(),
            players: vec![uuid],
            entities: false,
        };
        self.run_part(part, Some(reach), Some(made), answer);
    }

    fn run_part(
        &mut self,
        part: &Part,
        reach: Option<Reach>,
        made: Option<u64>,
        answer: Sender<Outcome>,
    ) {
        let src = &part.src;
        // The server's game holds every level (a region's, its own): it puts the command's in place.
        let own = if self.regions.link.is_none() {
            src.dim
        } else {
            self.dim
        };
        // An `execute in` scales the place from the sender's level, here as there.
        let named = horizon_gameplay::commands::region_scatter::selector_level(&part.root);
        let dimension = named.map_or(own, |_| src.dim);
        let source = super::execute::Source {
            entity: None,
            pos: src.pos,
            rot: src.rot,
            eyes: false,
            silent: src.silent,
            store: None,
            dimension,
            origin_dimension: own,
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
            game.exec.reach = reach;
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
        let mut more = std::mem::replace(&mut self.regions.scatter_rx, outer_scattered);
        more.append(&mut part.spread.take_more(made));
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

    /// The region `id`'s game `w` has split off this one: it has the commands this one has run or has still to run.
    pub(in crate::game) fn region_born(&self, w: &mut Game<'_>, id: RegionId) {
        (w.regions.ran_scatters).clone_from(&self.regions.ran_scatters);
        let abandoned = self.regions.abandoned.as_deref();
        (self.regions.tasks).region_born(id, self.queue_id(), abandoned);
        if self.regions.link.is_none() {
            // Someone may have come back to the server's game after it ran one that had yet to reach them.
            let players: Vec<u128> = w.players_here().collect();
            self.regions.tasks.send_after(&players, abandoned);
        }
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

impl Game<'_> {
    /// Asks every other game for its candidates for the picks the command `root`/`ctx` makes among every game's
    /// entities, and holds the command until they answer (`run_answered_picks`): then it runs here, as its sender,
    /// with the picks made among all of them. True when it is held: the sender is told what it does then.
    pub(in crate::game) fn ask_picks(&mut self, root: &Context, ctx: &Context) -> bool {
        let picks = horizon_gameplay::commands::region_scatter::unpicked(self, root, ctx);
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
            tasks.region(
                id,
                move |g| {
                    let _ = tx.send(g.candidates(&picks, &src));
                },
                self.regions.abandoned.as_deref(),
            );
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
            let picked = horizon_gameplay::commands::region_scatter::pick_among(
                s,
                origin,
                found,
                &mut self.world.random,
            );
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
        let level = p.src.dim;
        let part = Part {
            id: tasks.next_scatter(),
            root: p.root,
            ctx: p.ctx,
            src: p.src,
            selectors: Vec::new(),
            spread: Arc::new(Spread::new(self.queue_id())),
            pins,
            holders,
            sums: false,
            from_test: false,
            level,
            in_level: false,
        };
        self.run_scatter_part(&part, None, p.answer);
    }
}
