//! `/execute` (ExecuteCommand): walk the parsed redirect chain, forking and
//! filtering command sources, then run the final command once per source,
//! reporting each result to the `store` callbacks of its source.
use super::{Arg, Context, Dim, Game, R, Target, data::DataRef, err, wrap_degrees};
use horizon_client::{
    command::CommandError,
    nbt_path::{NbtPath, PathError},
    text::Text,
};
use horizon_core::geometry::trig;
use horizon_core::nbt::Tag;
use horizon_world::{heightmap::HeightmapType, worldgen::terrain::TerrainBlockStates};
use std::cell::OnceCell;

/// One if/unless step shared by its sources. Resolve the path only after
/// reading the source data, and never reuse a source's match count.
struct Condition<'a> {
    context: &'a Context,
    want: bool,
    path: OnceCell<Result<NbtPath, PathError>>,
}

impl Condition<'_> {
    fn data_matches(&self, data: &Tag) -> R<(bool, i32)> {
        let Some(Arg::Str(text)) = self.context.get("path") else {
            return Ok((false, 0));
        };
        let path = self
            .path
            .get_or_init(|| NbtPath::parse(text))
            .as_ref()
            .map_err(|e| horizon_client::data_cmd::path_error(e.clone()))?;
        let n = path.count(data) as i32;
        Ok((n > 0, n))
    }
}

/// `CommandSourceStack` fields Horizon models: the executing entity (None for
/// the server), position, rotation, anchor, whether feedback is suppressed
/// and the chain of `store` callbacks.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct Source {
    pub entity: Option<Target>,
    pub pos: [f64; 3],
    pub rot: [f32; 2],
    /// EntityAnchorArgument.Anchor: eyes (true) or feet.
    pub eyes: bool,
    /// `withSuppressedOutput`: functions do not print feedback.
    pub silent: bool,
    /// Index of the newest `store` in `ExecState::stores`.
    pub store: Option<u32>,
    /// The level this command source uses. Horizon has only this dimension's
    /// chunks loaded in the single-player client.
    pub dimension: Dim,
    /// Output origin, unchanged by `execute in` or `execute at`.
    pub origin_dimension: Dim,
    /// Whether a player submitted this source, unchanged by executor modifiers.
    pub origin_player: bool,
    /// The dimension `execute in` named, if any: a server teleports its
    /// players there (`TeleportCommand` into the source's level).
    pub level: Option<super::super::Dim>,
    /// The command block whose output this source is
    /// (`BaseCommandBlock.CloseableCommandBlockSource`).
    pub block: Option<(i32, i32, i32)>,
    /// The command block minecart whose output this source is.
    pub cart: Option<u32>,
    /// The issuing command block's name, captured when the source was
    /// created (`BaseCommandBlock`'s constant names provider), interned in
    /// `BLOCK_NAMES` so the source stays `Copy`: a function that destroys
    /// or renames its block before banning still records the name the
    /// block had when it issued the command.
    pub block_name: Option<u32>,
}

/// The names command blocks have issued commands under, interned as
/// `Source::block_name` indices. One entry per distinct name a performing
/// block has had; a name is looked up only by the commands it issued.
static BLOCK_NAMES: std::sync::Mutex<Vec<Text>> = std::sync::Mutex::new(Vec::new());

/// Interns `name`, the name a command block source is created with.
pub(in crate::game) fn capture_block_name(name: Text) -> u32 {
    let mut names = BLOCK_NAMES.lock().unwrap();
    if let Some(id) = names.iter().position(|held| *held == name) {
        return id as u32;
    }
    names.push(name);
    (names.len() - 1) as u32
}

/// The name interned as `id` by [`capture_block_name`].
pub(in crate::game) fn captured_block_name(id: u32) -> Option<Text> {
    BLOCK_NAMES.lock().unwrap().get(id as usize).cloned()
}

/// Whether what a `store` writes is the server's, not a level's: the scoreboard, bossbars and storage (the global
/// tick's, global_scores.rs). Every region has a copy of them; an entity's or a block's data is in one game alone.
fn server_keeps(t: &StoreTarget) -> bool {
    matches!(
        t,
        StoreTarget::Score(..)
            | StoreTarget::Bossbar(..)
            | StoreTarget::Data(DataRef::Storage(_), ..)
    )
}

/// Where `execute store` writes.
#[derive(Clone, Debug)]
pub(in crate::game) enum StoreTarget {
    Score(Vec<String>, String),
    Bossbar(String, bool),
    Data(DataRef, NbtPath, String, f64),
}
#[derive(Clone, Debug)]
pub(in crate::game) struct StoreEntry {
    /// `store result` (true) or `store success`.
    result: bool,
    target: StoreTarget,
    parent: Option<u32>,
}
/// Command execution state shared across nested commands and functions.
#[derive(Default)]
pub(in crate::game) struct ExecState {
    stores: Vec<StoreEntry>,
    /// Commands run since the outermost one began.
    pub commands: u32,
    /// `ExecutionContext.commandLimit`, read when the outermost command began.
    pub limit: Option<u32>,
    /// What the last leaf command reports to its `store` callbacks: None for
    /// the default, `Some(None)` for nothing (a function that did not
    /// `return`), `Some(Some((success, result)))` for an explicit value.
    pub callback: Option<Option<(bool, i32)>>,
    /// The innermost function frame's `return`.
    pub returned: Option<Option<i32>>,
    /// The `execute` chains and functions running, each of which holds command sources
    /// (left_entities.rs).
    pub source_frames: u32,
    /// Function IDs in execution order, with the active frame last.
    pub functions: Vec<String>,
    pub prepared_function: Option<super::super::functions::PreparedFunctionCall>,
    /// `/debug function` is tracing (`ExecutionControl.tracer`).
    pub tracing: bool,
    /// Original input for the active parsed mod command, including any execute prefix.
    pub native_command_input: Option<String>,
    /// The leaf text of the mod command whose `run_mod_command` listeners run
    /// (`ServerHost::mod_command_raw`).
    pub native_command_raw: Option<String>,
    /// The failure a `run_mod_command` listener recorded for the running mod
    /// command (`ServerHost::mod_command_fail`); the first one wins.
    pub native_command_failure: Option<Text>,
    /// The command running was also sent to other regions (`region_scatter.rs`): the lines inside it are the
    /// command's own and are not sent on.
    pub in_scatter: bool,
    /// The players a selector that picks a few (`@p`, `@r`, `limit=`, `sort=`) picked among every region's
    /// (region_scatter.rs, `pin_picks`): each game the command runs in finds those it holds, not its own pick.
    pub pins: Vec<(super::Selector, Vec<u128>)>,
    /// The players another game's command is for here, when some have had it in another game (region_scatter.rs).
    pub reach: Option<super::region_scatter::Reach>,
    /// The score holders the selectors of a command given to the server thread's game found where it was typed
    /// (region_scatter.rs, `holder_pins`): `@s` is the player who typed it, though that game does not hold them.
    pub holder_pins: Vec<(super::Selector, Vec<horizon_client::scoreboard_cmd::Holder>)>,
    /// The `store` results of a command sent to other regions as well, held until they answer: each delivery's
    /// callbacks, success and value. The total is stored once all have (`store_across`).
    pub held_stores: Option<Vec<(Vec<StoreEntry>, bool, i32)>>,
    /// This game runs another game's command for the targets it holds, and that game adds up the results: its
    /// `store` callbacks are that game's to call.
    pub stores_elsewhere: bool,
}

/// A modifier that brings the sources to `max_command_forks` ends the chain
/// (`BuildContexts.ERROR_FORK_LIMIT_REACHED`); the error is only shown when
/// no fork came before it (`CommandSourceStack.handleError`).
fn fork_limit_reached(forked: bool, limit: usize) -> R<i32> {
    if forked {
        Ok(0)
    } else {
        Err(err("command.forkLimit", &[&limit]))
    }
}

/// Java's `(int)`/`(short)`/`(byte)` narrowing of a double.
fn java_int(v: f64) -> i32 {
    v as i32
}

impl Game<'_> {
    /// The source a command typed by the player starts from.
    pub(in crate::game) fn player_source(&self) -> Source {
        Source {
            // The server console has no entity (CommandSourceStack of the server).
            entity: self.player.is_some().then_some(Target::Player),
            pos: self.source_position(),
            rot: self.source_rotation(),
            eyes: false,
            silent: false,
            store: None,
            dimension: self.dim,
            origin_dimension: self.dim,
            origin_player: self.player.is_some(),
            level: None,
            block: None,
            cart: None,
            block_name: None,
        }
    }
    /// The server as a source (function ticks and schedules): the world spawn.
    pub(in crate::game) fn server_source(&self) -> Source {
        Source {
            entity: None,
            pos: self.server_position(),
            rot: [0.0, 0.0],
            eyes: false,
            silent: true,
            store: None,
            dimension: self.dim,
            origin_dimension: self.dim,
            origin_player: false,
            level: None,
            block: None,
            cart: None,
            block_name: None,
        }
    }
    pub(in crate::game) fn target_rotation(&self, t: Target) -> [f32; 2] {
        if let Some(left) = self.left_entity(t) {
            return left.rotation;
        }
        match t {
            Target::Player => [self.yaw, self.pitch],
            Target::Guest(conn) => self
                .command_guest(conn)
                .map_or([0.0; 2], |g| [g.yaw, g.pitch]),
            Target::Mob(id) => self
                .mob_by_id(id)
                .map_or([0.0; 2], |m| [m.yaw, m.head_pitch]),
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|a| a.id == id)
                .map_or([0.0; 2], |a| [a.yaw, a.pitch]),
            Target::Boat(id) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map_or([0.0; 2], |b| [b.yaw, b.pitch]),
            Target::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map_or([0.0; 2], |c| [c.yaw, c.pitch]),
            Target::Fangs(id) => self
                .fangs
                .list
                .iter()
                .find(|f| f.id == id)
                .map_or([0.0; 2], |f| [f.yaw, 0.0]),
            Target::General(id) => self.general_row(id).map_or([0.0; 2], |row| row.rotation),
            Target::Other(id) => self
                .others
                .iter()
                .find(|o| o.id == id)
                .map_or([0.0; 2], |o| [o.yaw, o.pitch]),
            // A cloud keeps its rotation in its saved compound (the model has no slot for it).
            Target::Cloud(id) => self
                .persist
                .raw
                .get(&id)
                .map_or([0.0; 2], horizon_client::entity_nbt::loaded_rotation),
            // The kinds `/rotate` turns in `set_rotation_in_level`: each reads
            // back the slot its writer wrote (see vehicle_teleport.rs), so a
            // rotation selector or a relative turn (`rotate @s ~ ~` under
            // `at @s`) sees the turn instead of [0, 0].
            Target::Tnt(id) => self
                .tnts
                .iter()
                .find(|t| t.id == id)
                .map_or([0.0; 2], |t| t.rotation),
            Target::Item(id) => self
                .dropped
                .iter()
                .find(|item| item.id == id)
                .map_or([0.0; 2], |item| item.rotation),
            Target::Orb(id) => self
                .orbs
                .iter()
                .find(|o| o.id == id)
                .map_or([0.0; 2], |o| o.rotation),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .map_or([0.0; 2], |p| [p.yaw, p.pitch]),
            Target::Falling(id) => self
                .falling
                .iter()
                .find(|f| f.id == id)
                .map_or([0.0; 2], |f| f.rotation),
            Target::Rocket(id) => self
                .rockets
                .iter()
                .find(|r| r.id == id)
                .map_or([0.0; 2], |r| r.rotation),
            Target::Trident(id) => self
                .tridents
                .iter()
                .find(|t| t.id == id)
                .map_or([0.0; 2], |t| [t.yaw, t.pitch]),
            Target::Crystal(id) => self
                .crystals
                .iter()
                .find(|c| c.id == id)
                .map_or([0.0; 2], |c| c.rotation),
            // The dragon model keeps no pitch: its save writes 0.0.
            Target::Dragon(id) => self.dragon.get(id).map_or([0.0; 2], |d| [d.yaw, 0.0]),
            // A cushion's yaw is its own; its pitch stays in its saved
            // compound, as `cushion_to_nbt` reads it.
            Target::Cushion(id) => {
                self.cushions
                    .iter()
                    .find(|c| c.id == id)
                    .map_or([0.0; 2], |c| {
                        [
                            c.yaw,
                            self.persist.raw.get(&id).map_or(0.0, |raw| {
                                horizon_client::entity_nbt::loaded_rotation(raw)[1]
                            }),
                        ]
                    })
            }
            // A spawner's rotation lives in its saved compound (normalized
            // at load), where `/rotate` writes it.
            Target::Spawner(id) => {
                self.ominous_spawners
                    .iter()
                    .find(|s| s.id == id)
                    .map_or([0.0; 2], |s| {
                        s.raw
                            .as_deref()
                            .map_or([0.0; 2], horizon_client::entity_nbt::loaded_rotation)
                    })
            }
            // A painting's yaw is its facing's (`painting_to_nbt`); its pitch
            // is the loaded one `/rotate` writes into its saved compound.
            Target::Painting(id) => {
                self.paintings
                    .iter()
                    .find(|p| p.id == id)
                    .map_or([0.0; 2], |p| {
                        [
                            f32::from(p.facing) * 90.0,
                            self.persist.raw.get(&id).map_or(0.0, |raw| {
                                horizon_client::entity_nbt::loaded_rotation(raw)[1]
                            }),
                        ]
                    })
            }
            // A frame's rotation is its facing's (`ItemFrame.setDirection`), as its save has it.
            Target::Frame(id) => self
                .item_frames
                .iter()
                .find(|f| f.id == id)
                .map_or([0.0; 2], |f| {
                    horizon_client::entity_nbt::frame_rotation(f.facing)
                }),
            _ => [0.0; 2],
        }
    }
    /// The target's yaw and pitch in degrees at the start of the current tick
    /// (`Entity.yRotO`, `xRotO`), or `None` for kinds that do not store a
    /// previous rotation.
    pub(in crate::game) fn target_previous_rotation(&self, t: Target) -> Option<[f32; 2]> {
        match t {
            // During a guest's turn `Target::Player` is that guest, whose
            // record stores no previous rotation; `rope_rot_old` is the outer
            // player's, so it must not answer for the guest.
            Target::Player if self.lan_acting.is_none() => self
                .player
                .as_ref()
                .map(|_| [self.rope_rot_old.0, self.rope_rot_old.1]),
            Target::Mob(id) => self
                .mob_by_id(id)
                .map(|m| [m.previous_yaw, m.previous_head_pitch]),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|a| a.id == id)
                .map(|a| [a.previous_yaw, a.previous_pitch]),
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|a| a.id == id)
                .map(|a| [a.previous_yaw, a.previous_pitch]),
            Target::Boat(id) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map(|b| [b.previous_yaw, b.previous_pitch]),
            Target::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| [c.previous_yaw, c.previous_pitch]),
            Target::Dragon(id) => self.dragon.get(id).map(|d| [d.previous_yaw, 0.0]),
            Target::General(id) => self.general_row(id).map(|row| row.previous_rotation),
            _ => None,
        }
    }
    pub(in crate::game) fn target_eye_height(&self, t: Target) -> f64 {
        if let Some(left) = self.left_entity(t) {
            return left.eye_height;
        }
        match t {
            Target::Player => self
                .player
                .as_ref()
                .map_or(1.62, |p| f64::from(p.dimensions.eye_height)),
            Target::Guest(conn) => self.command_guest(conn).map_or(1.62, |g| g.eye_height()),
            Target::Mob(id) => self.mob_by_id(id).map_or(0.0, |m| m.eye_y() - m.position.y),
            // EntityDimensions.defaultEyeHeight, including a per-row resize.
            Target::General(id) => self.general_row(id).map_or(0.0, |row| {
                f64::from(row.effective_dimensions().1 as f32 * 0.85)
            }),
            // ArmorStand.getDefaultDimensions: a marker's are empty, a small
            // stand's are BABY_DIMENSIONS, whose eye height is 0.9875F.
            Target::Stand(id) => match self.armor_stands.iter().find(|a| a.id == id) {
                Some(a) => a.eye_height(),
                None => self.type_eye_height(&self.target_type(t)),
            },
            Target::Item(id) => self.dropped.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Orb(id) => self.orbs.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Boat(id) => self.boats.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Cart(id) => self.carts.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|e| e.id == id)
                .map_or_else(
                    || self.type_eye_height(&self.target_type(t)),
                    |e| e.eye_height(),
                ),
            Target::Tnt(id) => self.tnts.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Falling(id) => self.falling.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Rocket(id) => self.rockets.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Trident(id) => self.tridents.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Frame(id) => self.item_frames.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Painting(id) => self.paintings.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            Target::Cushion(id) => self.cushions.iter().find(|e| e.id == id).map_or_else(
                || self.type_eye_height(&self.target_type(t)),
                |e| e.eye_height(),
            ),
            // Entity.getEyeHeight: the type's dimensions.
            _ => self.type_eye_height(&self.target_type(t)),
        }
    }
    /// `EntityType.getDimensions().eyeHeight()` from `entity-types.json`,
    /// read once: a float, widened as `Entity.getEyeY` does.
    fn type_eye_height(&self, ty: &str) -> f64 {
        static EYE_HEIGHTS: std::sync::OnceLock<std::collections::HashMap<String, f64>> =
            std::sync::OnceLock::new();
        EYE_HEIGHTS
            .get_or_init(|| {
                std::fs::read(self.options.resources.join("entity-types.json"))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| {
                        v.as_object().map(|o| {
                            o.iter()
                                .filter_map(|(k, t)| {
                                    Some((k.clone(), f64::from(t["eye_height"].as_f64()? as f32)))
                                })
                                .collect()
                        })
                    })
                    .unwrap_or_default()
            })
            .get(ty)
            .copied()
            .unwrap_or(0.0)
    }
    /// EntityAnchorArgument.Anchor.apply.
    pub(super) fn anchor_position(&self, s: &Source) -> [f64; 3] {
        let Some(t) = s.entity.filter(|_| s.eyes) else {
            return s.pos;
        };
        let height = match self.command_source_eyes {
            Some((of, height)) if of == t => height,
            _ => self.target_eye_height(t),
        };
        [s.pos[0], s.pos[1] + height, s.pos[2]]
    }
    /// Evaluate `f` with `source` as the command source, in the source's
    /// level (`CommandSourceStack.getLevel`): a server puts that level in
    /// place for it.
    pub(in crate::game) fn with_source<T>(
        &mut self,
        source: Source,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        // The anchor's entity can be in another level than the source.
        let eyes = source.entity.filter(|_| source.eyes).and_then(|t| {
            let height = self.beside(t, |g| g.target_eye_height(t))?;
            Some((t, height))
        });
        let previous_eyes = std::mem::replace(&mut self.command_source_eyes, eyes);
        let previous = self.command_source.replace(source);
        // Opening a level can call mods after the swap, before it returns.
        let mut back = Some(self.dim);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            back = self.enter_command_level(source.dimension);
            f(self)
        }));
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        self.command_source = previous;
        self.command_source_eyes = previous_eyes;
        out.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
    /// `CommandSourceStack.getLevel`: the source's own level (`execute in`,
    /// which `with_source` puts in place), the console's Overworld, or the
    /// acting body's level.
    pub(super) fn source_level(&self) -> Dim {
        match self.command_source.and_then(|s| s.level) {
            Some(level) => level,
            None if self.source_entity().is_none() => Dim::Overworld,
            None => self.dim,
        }
    }

    // ---- running commands -----------------------------------------------

    /// Standalone commands can run synchronously from a mod hook in another command.
    pub(in crate::game) fn with_command_frame<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::take(&mut self.exec);
        // Results and stores belong to this invocation, but left_entities is
        // shared. Keep the enclosing source holds alive through a nested
        // command, including one run by a function's travel callback.
        self.exec.source_frames = outer.source_frames;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self)));
        self.exec = outer;
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    /// Run one command line with `source` (no error reporting): the entry
    /// for functions and `execute run`.
    pub(in crate::game) fn execute_line(&mut self, line: &str, source: Source) -> R<i32> {
        let d = self.ui.dispatcher.0.clone();
        let parse = d.parse(line, &self.ui.registries);
        let (ctx, _) = parse.executable()?;
        let ctx = ctx.clone();
        let input = (ctx.command == Some("native_mod_command")).then_some(parse.input);
        let saved = std::mem::replace(&mut self.exec.native_command_input, input);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.with_source(source, |g| g.run_parsed_chain(&parse.context, &ctx))
        }));
        self.exec.native_command_input = saved;
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
    /// Validate arguments that need the loaded world before any redirects or result consumers run.
    pub(super) fn run_parsed_chain(&mut self, root: &Context, ctx: &Context) -> R<i32> {
        self.validate_loot_argument(ctx)?;
        self.run_chain(root, ctx)
    }
    /// Run a parsed command (`root` is the first context; `ctx` the one with
    /// the executable node): `execute` and `return` walk their own chains.
    pub(in crate::game) fn run_chain(&mut self, root: &Context, ctx: &Context) -> R<i32> {
        // What a command changes is the command's (`block_changed_by`): `/setblock`, `/fill`...
        // A copy routed to the region that owns its target runs there under its own scope.
        if horizon_world::level::change_cause::active() {
            return horizon_world::level::change_cause::scope(
                || horizon_world::level::change_cause::ChangeCause::Command,
                || self.run_chain_regioned(root, ctx),
            );
        }
        self.run_chain_regioned(root, ctx)
    }

    fn run_chain_regioned(&mut self, root: &Context, ctx: &Context) -> R<i32> {
        // A command on blocks another region owns, or on what only the server thread's game keeps, runs there
        // alone (region_scatter.rs).
        if let Some(home) = self.command_home(root, ctx)? {
            self.route_out(home, root, ctx);
            return Ok(0);
        }
        // A selector that picks a few among every game's entities, or a test that counts them, waits for every
        // game's candidates; the command runs once they are in (region_scatter.rs).
        if self.ask_picks(root, ctx) {
            return Ok(0);
        }
        // A command that works on targets other regions hold is sent to them as well, and runs here for
        // what this game holds (region_scatter.rs).
        let pinned = self.exec.pins.len();
        self.pin_picks(root, ctx);
        let holders = self.pin_holders(root);
        let result = match self.scatter_plan(root, ctx) {
            None => self.run_chain_caused(root, ctx),
            Some(plan) => {
                let sums = self.scatter_sums(root);
                let sent = self.regions.scatter_rx.len();
                self.scatter_out(plan, root, ctx);
                self.exec.in_scatter = true;
                let outer = sums.then(|| self.exec.held_stores.replace(Vec::new()));
                let result = self.run_chain_caused(root, ctx);
                if let Some(outer) = outer {
                    let held =
                        std::mem::replace(&mut self.exec.held_stores, outer).unwrap_or_default();
                    self.store_across(held, sent);
                }
                self.exec.in_scatter = false;
                result
            }
        };
        self.exec.pins.truncate(pinned);
        if let Some(outer) = holders {
            self.exec.holder_pins = outer;
        }
        result
    }

    /// The commands this execution may run: a change of the game rule is for the next one.
    pub(in crate::game) fn command_limit(&mut self) -> u32 {
        let rules = &self.ui.rules;
        *self.exec.limit.get_or_insert_with(|| {
            rules
                .int_at(horizon_client::gamerules::vanilla::MAX_COMMAND_SEQUENCE_LENGTH)
                .max(1) as u32
        })
    }
    fn run_chain_caused(&mut self, root: &Context, ctx: &Context) -> R<i32> {
        self.exec.commands += 1;
        let limit = self.command_limit();
        if self.exec.commands > limit {
            // `ExecutionContext.runCommandQueue`, once for everything the first command ran.
            if self.exec.commands - 1 == limit {
                log::info!("Command execution stopped due to limit (executed {limit} commands)");
            }
            return Err(err("command.failed", &[]));
        }
        match root.literals.first().map(String::as_str) {
            Some("execute") if root.command != Some("native_mod_command") => self.run_execute(root),
            Some("return") if root.child.is_some() => self.run_return_run(root),
            _ => {
                let id = ctx.command.unwrap_or("");
                self.run_leaf(id, ctx)
            }
        }
    }
    /// Run a leaf command and report its outcome to the `store` callbacks.
    pub(in crate::game) fn run_leaf(&mut self, id: &str, ctx: &Context) -> R<i32> {
        self.exec.callback = None;
        let store = self.command_source.and_then(|s| s.store);
        // Not through `execute_command`, whose frame a recursing function would keep at
        // every level.
        let result = if id == "function" {
            self.cmd_function(ctx)
        } else {
            self.execute_command(id, ctx)
        };
        let custom = self.exec.callback.take();
        let outcome = match (&result, custom) {
            (_, Some(c)) => c,
            (Ok(v), None) => Some((true, *v)),
            // `ContextChain.runExecutable` reports a `CommandSyntaxException`
            // to the result consumer; any other exception skips it.
            (Err(e), None) if e.unexpected => None,
            (Err(_), None) => Some((false, 0)),
        };
        if let Some((success, value)) = outcome {
            self.deliver(store, success, value);
        }
        result
    }
    /// `CommandResultCallback`s of a source's `store` chain, oldest first.
    fn deliver(&mut self, store: Option<u32>, success: bool, value: i32) {
        // The outermost source's own CommandResultCallback (harness record).
        if self.exec.functions.is_empty()
            && let Some(results) = self.cmds.results.as_mut()
        {
            results.push((success, value));
        }
        let mut chain = Vec::new();
        let mut at = store;
        while let Some(i) = at {
            let Some(e) = self.exec.stores.get(i as usize) else {
                break;
            };
            chain.push(e.clone());
            at = e.parent;
        }
        if chain.is_empty() || self.exec.stores_elsewhere {
            return;
        }
        chain.reverse();
        if let Some(held) = self.exec.held_stores.as_mut() {
            held.push((chain, success, value));
            return;
        }
        self.store_chain(&chain, success, value);
    }
    /// Calls the `store` callbacks `chain`, oldest first. A region writes scores, bossbars and storage into its
    /// copy of them, which the global tick takes in (global_scores.rs).
    pub(in crate::game) fn store_chain(&mut self, chain: &[StoreEntry], success: bool, value: i32) {
        for e in chain {
            let v = if e.result { value } else { i32::from(success) };
            self.store_value(&e.target, v);
        }
    }
    /// The `store` results `held` of a command this game also sent to other regions (the answers it is owed are
    /// `scatter_rx` from `sent` on), stored with every region's results added: what is kept on the server
    /// thread's game once all have answered, there; anything else (an entity's or a block's data, which another
    /// game cannot reach) at once, with this game's own result.
    fn store_across(&mut self, held: Vec<(Vec<StoreEntry>, bool, i32)>, sent: usize) {
        if held.is_empty() {
            return;
        }
        let parts: Vec<_> = self.regions.scatter_rx.drain(sent..).collect();
        let origin = self.queue_id();
        let mut later = Vec::new();
        for (chain, success, value) in held {
            let (server, here): (Vec<_>, Vec<_>) = chain.into_iter().partition(|e| {
                origin == crate::game::region_tasks::SERVER || server_keeps(&e.target)
            });
            self.store_chain(&here, success, value);
            if !server.is_empty() {
                later.push((server, success, value));
            }
        }
        // The answers are passed on to whoever waits for the command's lines, once the stores have them.
        let (tx, rx) = std::sync::mpsc::channel();
        let owed: usize = parts.iter().map(|(_, n)| n).sum();
        if owed > 0 {
            self.regions.scatter_rx.push((rx, owed));
        }
        let local = crate::game::region_tasks::Outcome::default();
        self.regions.tasks.gather(
            parts,
            local,
            Box::new(move |server, _, got| {
                let more: i32 = got.iter().filter(|o| o.ok).map(|o| o.result).sum();
                let any = got.iter().any(|o| o.ok);
                for (chain, success, value) in later {
                    server.store_chain(&chain, success || any, value.saturating_add(more));
                }
                for o in got {
                    let _ = tx.send(o);
                }
            }),
            self.regions.abandoned.as_deref(),
        );
    }
    /// Whether the command `root` sent to other regions adds up their results for its `store` callbacks: one
    /// with no fork on entities before its command (`execute store ... run kill @e`, or a command alone). One that
    /// forks (`execute as @a store ...`) stores each executor's result in the region that runs it.
    pub(in crate::game) fn scatter_sums(&self, root: &Context) -> bool {
        if root.literals.first().map(String::as_str) != Some("execute") {
            return true;
        }
        let mut c = Some(root);
        while let Some(n) = c {
            let word = n
                .literals
                .iter()
                .map(String::as_str)
                .find(|w| *w != "execute")
                .unwrap_or("");
            if matches!(word, "as" | "at") {
                return false;
            }
            c = n.child.as_deref();
        }
        true
    }
    fn store_value(&mut self, target: &StoreTarget, value: i32) {
        match target {
            StoreTarget::Score(holders, objective) => {
                if self.score.board.objective(objective).is_none() {
                    return;
                }
                for h in holders {
                    self.score.board.set(h, objective, value);
                }
            }
            StoreTarget::Bossbar(id, is_value) => self.set_bossbar_value(id, *is_value, value),
            StoreTarget::Data(r, path, kind, scale) => {
                let Ok(mut data) = self.data_of(r) else {
                    return;
                };
                let v = f64::from(value) * scale;
                let tag = match kind.as_str() {
                    "int" => Tag::Int(java_int(v)),
                    "float" => Tag::Float((v as f32).to_bits()),
                    "short" => Tag::Short(java_int(v) as i16),
                    "long" => Tag::Long(v as i64),
                    "double" => Tag::Double(v.to_bits()),
                    _ => Tag::Byte(java_int(v) as i8),
                };
                if path.set(&mut data, &tag).is_ok() {
                    let _ = self.set_data_of(r, data);
                }
            }
        }
    }

    /// ExecuteCommand: `ctx` is the context holding the `execute` literal.
    pub(in crate::game) fn run_execute(&mut self, ctx: &Context) -> R<i32> {
        let frame = self.hold_sources();
        let result = self.run_execute_sources(ctx);
        self.release_sources(frame);
        result
    }
    #[inline(never)]
    fn run_execute_sources(&mut self, ctx: &Context) -> R<i32> {
        // BuildContexts: a modifier may not bring the sources to this many.
        let fork_limit =
            self.ui
                .rules
                .int_at(horizon_client::gamerules::vanilla::MAX_COMMAND_FORKS) as usize;
        let mut sources = vec![self.command_source.unwrap_or_else(|| self.player_source())];
        let mut c = ctx;
        // A fork modifier (as, at, positioned as, rotated as, facing entity,
        // on, a non-terminal if/unless) makes later errors silent
        // (CommandSourceStack.handleError with `forked`).
        let mut forked = false;
        // Nested execute/conditional/other modifier variants retain the old path.
        let mut function_batch_path = ctx.range.0 <= 1 && self.exec.functions.is_empty();
        let mut function_as_seen = false;
        loop {
            let word = c
                .literals
                .iter()
                .map(String::as_str)
                .find(|w| *w != "execute")
                .unwrap_or("");
            match word {
                "run" => {
                    let Some(command) = c.child.as_deref() else {
                        return Err(err("command.unknown.command", &[]));
                    };
                    let last = command.last_child();
                    if last.command.is_none() {
                        return Err(err("command.unknown.command", &[]));
                    }
                    let mut prepared = if function_batch_path
                        && function_as_seen
                        && command.literals.first().map(String::as_str) == Some("function")
                    {
                        self.prepare_function_batch(last, &sources)
                            .map(Vec::into_iter)
                    } else {
                        None
                    };
                    let mut total = 0;
                    let many = sources.len() > 1;
                    let mut failure = None;
                    for s in sources {
                        let result = if let Some(tasks) = prepared.as_mut() {
                            self.exec.prepared_function = tasks.next();
                            let result = self.with_source(s, |g| g.run_chain(command, last));
                            // Includes a command-cost rejection before the leaf and
                            // a return/error after the slot was consumed.
                            self.exec.prepared_function = None;
                            result
                        } else {
                            self.with_source(s, |g| g.run_chain(command, last))
                        };
                        match result {
                            Ok(n) => total += n,
                            // `handleError` with `forked` silences a command
                            // syntax error.
                            Err(e) if forked && !e.unexpected => {}
                            // Not a `CommandSyntaxException`: it escapes to
                            // `Commands.performCommand`'s catch, once, and the
                            // chain stops there.
                            Err(e) if e.unexpected => {
                                failure = Some(e);
                                break;
                            }
                            // Several sources: report each failure and carry on.
                            Err(e) if many => self.command_failure(e.message),
                            Err(e) => failure = Some(e),
                        }
                        if self.exec.returned.is_some() {
                            break;
                        }
                    }
                    return match failure {
                        Some(e) => Err(e),
                        None => Ok(total),
                    };
                }
                "if" | "unless" => {
                    function_batch_path = false;
                    // A test on what another game holds (another region's blocks, the server's scores): the
                    // rest of the chain runs there, from this test, with the one source it has now
                    // (region_scatter.rs).
                    if let [s] = sources[..]
                        && let Some(home) = self.with_source(s, |g| g.test_home(c))?
                    {
                        self.with_source(s, |g| g.route_test_out(home, c));
                        return Ok(0);
                    }
                    let condition = Condition {
                        context: c,
                        want: word == "if",
                        path: OnceCell::new(),
                    };
                    if c.child.is_none() {
                        return self.run_conditional_terminal(&condition, sources, forked);
                    }
                    forked = true;
                    let mut kept = Vec::new();
                    for s in sources {
                        // `BuildContexts`: an error in a fork modifier is
                        // silent and drops its source (`handleError` with
                        // `forked`); one that is not a `CommandSyntaxException`
                        // still reaches `Commands.performCommand`.
                        let (keep, _) = match self.with_source(s, |g| g.condition(&condition)) {
                            Ok(v) => v,
                            Err(e) if !e.unexpected => continue,
                            Err(e) => return Err(e),
                        };
                        if kept.len() + usize::from(keep) >= fork_limit {
                            return fork_limit_reached(forked, fork_limit);
                        }
                        if keep {
                            kept.push(s);
                        }
                    }
                    sources = kept;
                }
                _ => {
                    if word == "as" {
                        function_batch_path &= !function_as_seen;
                        function_as_seen = true;
                    } else if word != "store" {
                        function_batch_path = false;
                    }
                    forked |= match word {
                        "as" | "at" | "on" => true,
                        "positioned" | "rotated" => c.has("as"),
                        "facing" => c.has("entity"),
                        _ => false,
                    };
                    let mut next = Vec::new();
                    for s in sources {
                        let new = self.with_source(s, |g| g.modify(word, c, s))?;
                        if next.len() + new.len() >= fork_limit {
                            return fork_limit_reached(forked, fork_limit);
                        }
                        next.extend(new);
                    }
                    sources = next;
                }
            }
            match c.child.as_deref() {
                Some(child) => c = child,
                None => return Err(err("command.unknown.command", &[])),
            }
        }
    }
    /// A conditional that ends the chain runs as a command: a test per source.
    /// `CommandSourceStack.handleError`: error delivery depends on the fork flag,
    /// including a fork that yielded only one source; success feedback is unchanged.
    #[inline(never)]
    fn run_conditional_terminal(
        &mut self,
        condition: &Condition<'_>,
        sources: Vec<Source>,
        forked: bool,
    ) -> R<i32> {
        let want = condition.want;
        let numeric = ["entity", "data", "blocks", "items", "slots"]
            .iter()
            .any(|k| condition.context.has(k));
        let many = sources.len() > 1;
        let mut total = 0;
        let mut failure: Option<CommandError> = None;
        for s in sources {
            self.exec.callback = None;
            let (keep, count) = match self.with_source(s, |g| g.condition(condition)) {
                Ok(v) => v,
                Err(e) => {
                    self.deliver(s.store, false, 0);
                    if !forked {
                        if many {
                            self.command_failure(e.message);
                        } else {
                            failure = Some(e);
                        }
                    }
                    continue;
                }
            };
            if keep {
                let n = if want && numeric { count } else { 1 };
                let message = if want && numeric {
                    Text::translate(
                        "commands.execute.conditional.pass_count",
                        &[Text::literal(count.to_string())],
                    )
                } else {
                    Text::translate("commands.execute.conditional.pass", &[])
                };
                self.with_source(s, |g| g.feedback(message));
                self.deliver(s.store, true, n);
                total += n;
            } else {
                self.deliver(s.store, false, 0);
                let e = if !want && numeric {
                    err("commands.execute.conditional.fail_count", &[&count])
                } else {
                    err("commands.execute.conditional.fail", &[])
                };
                if !forked {
                    if many {
                        self.command_failure(e.message);
                    } else {
                        failure = Some(e);
                    }
                }
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(total),
        }
    }
    /// `return run <command>`: run it and return its result from the frame.
    fn run_return_run(&mut self, root: &Context) -> R<i32> {
        let Some(command) = root.child.as_deref() else {
            return Err(err("command.unknown.command", &[]));
        };
        let last = command.last_child();
        // `TraceCustomExecutor.runGuarded` refuses to run as a `return run`;
        // its error leaves the function frame alone.
        if last.command == Some("debug") && last.literals.iter().any(|l| l == "function") {
            return Err(err("commands.debug.function.noReturnRun", &[]));
        }
        let result = self.run_chain(command, last);
        // The command's own callbacks do not fire; the function frame gets
        // its result instead.
        match result {
            Ok(v) => self.finish_return(Some(v)),
            Err(e) => {
                self.finish_return(None);
                self.command_failure(e.message);
            }
        }
        self.exec.callback = Some(None);
        Ok(0)
    }
    /// `Frame.returnSuccess`/`returnFailure` then `discard`.
    pub(in crate::game) fn finish_return(&mut self, value: Option<i32>) {
        self.exec.returned = Some(value);
    }

    /// The source an `execute` looks for the entities of its first fork from, or the command's own. A modifier that
    /// needs an entity or the ground (`positioned as`, `positioned over`, `rotated as`, `facing entity`) is left out.
    #[inline(never)]
    pub(super) fn fork_source(&mut self, root: &Context) -> Option<Source> {
        let outer = self.command_source;
        if root.literals.first().map(String::as_str) != Some("execute") {
            return outer;
        }
        let mut at = outer.unwrap_or_else(|| self.player_source());
        for c in std::iter::successors(Some(root), |c| c.child.as_deref()) {
            let word = (c.literals.iter().map(String::as_str)).find(|w| *w != "execute");
            let word = match word {
                Some("as" | "at") | None => break,
                Some("positioned") if c.has("as") || c.has("over") => continue,
                Some("rotated") if c.has("as") => continue,
                Some("facing") if c.has("entity") => continue,
                Some(w @ ("in" | "positioned" | "align" | "anchored" | "rotated" | "facing")) => w,
                Some(_) => continue,
            };
            self.command_source = Some(at);
            match self.modify(word, c, at) {
                Ok(next) => at = next.first().copied().unwrap_or(at),
                // The chain ends there too.
                Err(_) => break,
            }
        }
        self.command_source = outer;
        Some(at)
    }

    /// The sources one modifier produces from `s`.
    ///
    /// `inline(never)` here and on `condition`, `run_conditional_terminal`,
    /// `prepare_function_batch` and `test_home`: `run_execute` is on the stack
    /// once per level of a function recursion, and their locals must not be
    /// (`Game::run_function`'s stack budget).
    #[inline(never)]
    fn modify(&mut self, word: &str, c: &Context, s: Source) -> R<Vec<Source>> {
        let targets = |g: &mut Self| -> R<Vec<Target>> {
            // An empty selection forks to nothing rather than failing.
            match c.get("targets") {
                Some(Arg::Entity(sel)) => {
                    let sel = sel.clone();
                    Ok(g.select(&sel))
                }
                _ => Ok(Vec::new()),
            }
        };
        Ok(match word {
            "as" => targets(self)?
                .into_iter()
                .map(|t| Source {
                    entity: Some(t),
                    ..s
                })
                .collect(),
            "at" => targets(self)?
                .into_iter()
                .filter_map(|t| {
                    // CommandSourceStack.withLevel(entity.level()).
                    let (level, pos, rot) = self.beside(t, |g| {
                        (
                            g.target_level(t),
                            g.target_position(t),
                            g.target_rotation(t),
                        )
                    })?;
                    Some(Source {
                        pos: pos?,
                        rot,
                        dimension: level,
                        // A second `at` in the level the first one named stays there.
                        level: (level != self.dim || s.level == Some(level)).then_some(level),
                        ..s
                    })
                })
                .collect(),
            "positioned" if c.has("as") => targets(self)?
                .into_iter()
                .filter_map(|t| {
                    // withPosition keeps the anchor (only `positioned <pos>`
                    // resets it to the feet).
                    Some(Source {
                        pos: self.beside(t, |g| g.target_position(t))??,
                        ..s
                    })
                })
                .collect(),
            "positioned" if c.has("over") => {
                let Some(Arg::Str(kind)) = c.get("heightmap") else {
                    return Ok(vec![s]);
                };
                let (x, z) = (s.pos[0].floor() as i32, s.pos[2].floor() as i32);
                if !self.world.chunks.contains_key(&(x >> 4, z >> 4)) {
                    return Err(err("argument.pos.unloaded", &[]));
                }
                let y = self.heightmap_at(kind, x, z);
                vec![Source {
                    pos: [s.pos[0], f64::from(y), s.pos[2]],
                    ..s
                }]
            }
            "positioned" => {
                let pos = self
                    .position_arg(c, "pos")
                    .ok_or_else(|| err("argument.pos.missing.double", &[]))?;
                vec![Source {
                    pos,
                    eyes: false,
                    ..s
                }]
            }
            "rotated" if c.has("as") => targets(self)?
                .into_iter()
                .filter_map(|t| {
                    let rot = self.beside(t, |g| g.target_rotation(t))?;
                    Some(Source { rot, ..s })
                })
                .collect(),
            "rotated" => {
                let rot = match c.get("rot") {
                    Some(Arg::Coords(r)) => r.rotation(s.rot),
                    _ => s.rot,
                };
                vec![Source { rot, ..s }]
            }
            "facing" if c.has("entity") => {
                let eyes = matches!(c.get("anchor"), Some(Arg::Anchor(true)));
                targets(self)?
                    .into_iter()
                    .filter_map(|t| {
                        let (p, eye_height) =
                            self.beside(t, |g| (g.target_position(t), g.target_eye_height(t)))?;
                        let [x, y, z] = p?;
                        let y = if eyes { y + eye_height } else { y };
                        Some(self.facing(s, [x, y, z]))
                    })
                    .collect()
            }
            "facing" => {
                let to = self
                    .position_arg(c, "pos")
                    .ok_or_else(|| err("argument.pos.missing.double", &[]))?;
                vec![self.facing(s, to)]
            }
            "align" => {
                let Some(Arg::Str(axes)) = c.get("axes") else {
                    return Ok(vec![s]);
                };
                let mut pos = s.pos;
                for (i, axis) in ['x', 'y', 'z'].into_iter().enumerate() {
                    if axes.contains(axis) {
                        pos[i] = pos[i].floor();
                    }
                }
                vec![Source { pos, ..s }]
            }
            "anchored" => vec![Source {
                eyes: matches!(c.get("anchor"), Some(Arg::Anchor(true))),
                ..s
            }],
            "in" => {
                // CommandSourceStack.withLevel scales the source position;
                // absolute coordinates passed to /tp are unaffected.
                let Some(Arg::Resource(dim)) = c.get("dimension") else {
                    return Ok(vec![s]);
                };
                if !Dim::exists(dim) {
                    return Err(err("argument.dimension.invalid", &[dim]));
                }
                let dimension = Dim::from_id(dim);
                let scale = horizon_world::dimension_type::DimensionFacts::teleportation_scale(
                    self.dimension_type_of(s.dimension),
                    self.dimension_type_of(dimension),
                );
                vec![Source {
                    pos: [s.pos[0] * scale, s.pos[1], s.pos[2] * scale],
                    dimension,
                    level: Some(dimension),
                    ..s
                }]
            }
            "summon" => {
                let Some(Arg::Resource(kind)) = c.get("entity").cloned() else {
                    return Ok(vec![s]);
                };
                let t = self.summon_for_execute(&kind, s.pos)?;
                vec![Source {
                    entity: Some(t),
                    ..s
                }]
            }
            "on" => {
                let Some(t) = s.entity else {
                    return Ok(Vec::new());
                };
                // A guest is known in every level; what it rides is only in its own.
                let back = self.enter_command_level(self.target_level(t));
                let found = self.beside(t, |g| g.relation(c, s));
                if let Some(back) = back {
                    self.enter_command_level(back);
                }
                found.unwrap_or_default()
            }
            "store" => vec![self.store_source(c, s)?],
            _ => return Err(err("command.unknown.command", &[])),
        })
    }
    /// Evaluate `f` where `t` is (`Entity.level()`): the level in place, or the other loaded
    /// one a selector found it in. None when no level holds it.
    pub(in crate::game) fn beside<T>(
        &mut self,
        t: Target,
        f: impl FnOnce(&mut Self) -> T,
    ) -> Option<T> {
        if self.target_position(t).is_some() {
            return Some(f(self));
        }
        self.in_target_level(t, f)
    }
    /// `ExecuteCommand.createRelationOperations`: the entities `on <relation>` reaches.
    fn relation(&mut self, c: &Context, s: Source) -> Vec<Source> {
        let Some(entity) = s.entity else {
            return Vec::new();
        };
        let Some(relation) = c.literals.last() else {
            return Vec::new();
        };
        let found = match self.left_entity(entity) {
            Some(left) => left.related(relation),
            None => self.related(relation, entity),
        };
        found
            .into_iter()
            // Not Entity.isRemoved: a dead player's body leaves its level.
            .filter(|t| {
                self.left_entity(*t).is_none()
                    && self.target_position(*t).is_some()
                    && !self.player_body_removed(*t)
            })
            .map(|t| Source {
                entity: Some(t),
                ..s
            })
            .collect()
    }
    /// The entities `on <relation>` reaches from `entity`, in the level in place.
    pub(in crate::game) fn related(&mut self, relation: &str, entity: Target) -> Vec<Target> {
        match relation {
            "owner" => match entity {
                // OwnableEntity.getOwner → EntityReference.getLivingEntity:
                // a marker or a display with that UUID is not an owner.
                Target::Mob(id) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .and_then(|m| m.extra.owner)
                    // A guest owner too, not only the player in place.
                    .and_then(|u| {
                        self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(u))
                    })
                    .filter(is_living)
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            },
            // Leashable.getLeashHolder: the server's resolved holder, not a
            // saved UUID that is still waiting for tickLeash to restore it.
            "leasher" => {
                let leash =
                    match entity {
                        Target::Mob(id) => self.mobs.iter().find(|m| m.id == id).and_then(|m| {
                            m.extra.leash.map(|holder| (holder, m.extra.leash_player))
                        }),
                        Target::Boat(id) => self
                            .boats
                            .iter()
                            .find(|b| b.id == id)
                            .and_then(|b| b.leash.map(|holder| (holder, b.leash_player))),
                        _ => None,
                    };
                leash
                    .and_then(|(holder, player)| match holder {
                        // The player who tied it (the host's when unrecorded).
                        horizon_client::mobs::leash::Holder::Player => {
                            let uuid = player.or(self.level.player_uuid)?;
                            self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(uuid))
                        }
                        horizon_client::mobs::leash::Holder::Mob(i) => Some(Target::Mob(i)),
                        horizon_client::mobs::leash::Holder::Boat(_)
                        | horizon_client::mobs::leash::Holder::Knot(_) => None,
                    })
                    .into_iter()
                    .collect()
            }
            // TraceableEntity.getOwner: who shot a projectile, who threw an
            // item, who summoned a vex, who lit a TNT.
            "origin" => match entity {
                Target::Projectile(id) => self
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| p.id == id)
                    .and_then(|p| {
                        // Projectile.getOwner resolves EntityReference<Entity>,
                        // including loaded owners that cannot be a Who.
                        let Some(owner) = p.owner else {
                            return p.owner_uuid.and_then(|uuid| {
                                self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(
                                    uuid,
                                ))
                            });
                        };
                        match (owner, p.guest) {
                            // A guest's shot: `Who::Player` is them.
                            (horizon_client::mobs::Who::Player, Some(conn))
                                if self.lan_acting == Some(conn) =>
                            {
                                Some(Target::Player)
                            }
                            (horizon_client::mobs::Who::Player, Some(conn)) => {
                                Some(Target::Guest(conn))
                            }
                            (horizon_client::mobs::Who::Player, None) => Some(Target::Player),
                            (horizon_client::mobs::Who::Mob(id), _) => Some(Target::Mob(id)),
                        }
                    })
                    .into_iter()
                    .collect(),
                Target::Item(id) => self
                    .dropped
                    .iter()
                    .find(|d| d.id == id)
                    .and_then(|d| d.thrower)
                    .and_then(|words| {
                        let uuid = words
                            .iter()
                            .fold(0u128, |all, w| all << 32 | u128::from(*w as u32));
                        self.target_by_uuid(uuid)
                    })
                    .into_iter()
                    .collect(),
                Target::Mob(id) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id && m.kind.id == "minecraft:vex")
                    .map(|m| m.extra.counter2 as u32)
                    .filter(|owner| *owner != 0)
                    .map(Target::Mob)
                    .into_iter()
                    .collect(),
                // Projectile.getOwner is any entity; the others go through
                // EntityReference.getLivingEntity.
                Target::Trident(_) | Target::Rocket(_) => {
                    self.stored_owner(entity).into_iter().collect()
                }
                Target::Tnt(_) | Target::Fangs(_) | Target::Cloud(_) => self
                    .stored_owner(entity)
                    .filter(is_living)
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            },
            "vehicle" => self.passenger_vehicle_target(entity).into_iter().collect(),
            "passengers" => {
                let mut passengers = self.player_passengers(entity);
                if let Some(id) = super::super::native_entities::target_id(entity) {
                    passengers.extend(
                        self.ordered_live_passengers(id)
                            .into_iter()
                            .filter_map(|id| self.level_entity(id as i32)),
                    );
                }
                passengers
            }
            "controller" => match entity {
                Target::Mob(id) if self.mobs.iter().any(|m| m.id == id && m.rider.is_some()) => {
                    vec![Target::Player]
                }
                _ => Vec::new(),
            },
            "target" | "attacker" => {
                let attacker = relation == "attacker";
                match entity {
                    Target::Mob(id) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .and_then(|m| {
                            if attacker {
                                m.ai.last_hurt_by
                            } else {
                                m.ai.target
                            }
                        })
                        .map(|w| match w {
                            horizon_client::mobs::Who::Player => {
                                // LivingEntity.getLastHurtByMob is the player
                                // who hit it, not whichever client is reading it.
                                match self
                                    .last_hurt_by_player
                                    .get(&id)
                                    .and_then(|credit| self.resolve_player_credit(*credit))
                                {
                                    Some(Some(conn))
                                        if attacker && self.lan_acting != Some(conn) =>
                                    {
                                        Target::Guest(conn)
                                    }
                                    _ => Target::Player,
                                }
                            }
                            horizon_client::mobs::Who::Mob(i) => Target::Mob(i),
                        })
                        .into_iter()
                        .collect(),
                    // Interaction.getTarget and getLastAttacker:
                    // Level.getPlayerByUUID, so only a player of its own level.
                    Target::Other(id) => self
                        .others
                        .iter()
                        .find(|o| o.id == id)
                        .and_then(|o| o.interaction)
                        .and_then(|i| if attacker { i.attack } else { i.interaction })
                        .and_then(|action| {
                            self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(
                                action.player,
                            ))
                        })
                        .filter(|t| t.is_player() && self.target_level(*t) == self.dim)
                        .into_iter()
                        .collect(),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
    /// `TraceableEntity.getOwner` for the entities that keep their owner as a
    /// UUID (`EntityReference`), looked up now: an owner who left is nobody.
    fn stored_owner(&mut self, entity: Target) -> Option<Target> {
        use horizon_client::mobs::Who;
        let uuid = match entity {
            Target::Tnt(id) => self.tnt_owner_reference(id),
            Target::Trident(id) => self.tridents.iter().find(|t| t.id == id)?.owner_uuid,
            Target::Rocket(id) => {
                let r = self.rockets.iter().find(|r| r.id == id)?;
                let (owner, guest, uuid) = (r.owner, r.guest, r.owner_uuid);
                uuid.or_else(|| self.tnt_owner_uuid(owner, guest))
            }
            Target::Fangs(id) => {
                let f = self.fangs.list.iter().find(|f| f.id == id)?;
                let (owner, uuid) = ((f.owner != 0).then_some(Who::Mob(f.owner)), f.owner_uuid);
                uuid.or_else(|| self.tnt_owner_uuid(owner, None))
            }
            Target::Cloud(id) => {
                let cloud = self.breath_clouds.iter().find(|c| c.id == id)?;
                cloud.potion.as_ref()?.owner_uuid
            }
            _ => None,
        }?;
        self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(uuid))
    }
    /// The players among `Entity.getPassengers` of `vehicle`: the player in
    /// place when it rides it, then the other players of the server riding it.
    /// A server's players are its guests, so a datapack running with no player
    /// in place still finds them.
    fn player_passengers(&self, vehicle: Target) -> Vec<Target> {
        let Some(id) = super::super::native_entities::target_id(vehicle) else {
            return Vec::new();
        };
        let in_place = self.player.is_some() && self.riding == Some(id);
        let guests = self.lan.iter().flat_map(|host| {
            host.hub
                .guests
                .iter()
                .filter(move |g| {
                    g.placed
                        && Some(g.conn) != self.lan_acting
                        && host.hub.here(g)
                        && g.vehicle == Some(id)
                })
                .map(|g| Target::Guest(g.conn))
        });
        in_place
            .then_some(Target::Player)
            .into_iter()
            .chain(guests)
            .collect()
    }
    /// `ServerLevel.getEntity(UUID)`: any entity of the level in place, not
    /// only mobs (displays, armor stands, items...). The map is keyed by id,
    /// so a killed entity and a later summon of the same UUID can both be
    /// in it; the one the level still holds is the entity.
    pub(in crate::game) fn target_with_uuid(&self, uuid: [i32; 4]) -> Option<Target> {
        if is_player_in_place(uuid, self.lan_acting_uuid, self.level.player_uuid) {
            if self.native_command_filter {
                return self
                    .player(horizon_client::lan::playerdata::ints_uuid(uuid))
                    .and_then(|player| self.native_entity_target(player.entity()));
            }
            return Some(Target::Player);
        }
        if let Some(index) = self.save_index()
            && let Some(id) = index.only_with_uuid(self, uuid)
        {
            return self.level_entity(i32::try_from(id).ok()?);
        }
        self.persist.uuids.iter().find_map(|(&id, found)| {
            if *found != uuid {
                return None;
            }
            self.level_entity(i32::try_from(id).ok()?)
        })
    }
    /// `Level.getHeight` for `execute positioned over <heightmap>`: one above
    /// the highest block of the column that `Heightmap.Types`' predicate
    /// counts, or the sea level + 1 outside -30000000 <= x, z < 30000000.
    /// WORLD_SURFACE is `!state.isAir()`; OCEAN_FLOOR is
    /// `#blocks_motion_in_heightmap`, MOTION_BLOCKING that or a fluid, and
    /// MOTION_BLOCKING_NO_LEAVES `#blocks_motion_in_heightmap_no_leaves` or a
    /// fluid. The tags, not `BlockState.isSolid()`: a cobweb or a bamboo
    /// sapling is solid but in neither tag, so the scan passes through it.
    fn heightmap_at(&self, kind: &str, x: i32, z: i32) -> i32 {
        if !(x >= -30000000 && z >= -30000000 && x < 30000000 && z < 30000000) {
            return self.dim.sea_level().wrapping_add(1);
        }
        let kind = match kind {
            "ocean_floor" => HeightmapType::OceanFloor,
            "motion_blocking" => HeightmapType::MotionBlocking,
            "motion_blocking_no_leaves" => HeightmapType::MotionBlockingNoLeaves,
            _ => HeightmapType::WorldSurface,
        };
        let facts = self.res.facts();
        let properties = &self.pack.assets.properties;
        for y in (self.world.bottom_y()..self.world.top_y()).rev() {
            let state = self.world.block(x, y, z);
            // `Heightmap.NOT_AIR` is `!state.isAir()`, so cave air and void
            // air are skipped as well as air.
            if facts.is_air(state) {
                continue;
            }
            if kind == HeightmapType::WorldSurface
                || kind.is_opaque(properties.heightmap_state(state))
            {
                return y + 1;
            }
        }
        self.world.bottom_y()
    }
    /// A `store` modifier: a new callback in the source's chain.
    fn store_source(&mut self, c: &Context, s: Source) -> R<Source> {
        let result = c.has("result");
        let target = if c.has("score") {
            let holders = self.score_holder_names(c, "targets", true)?;
            let Some(Arg::Str(objective)) = c.get("objective") else {
                return Err(err("command.failed", &[]));
            };
            // A region's copy of the scoreboard may not have an objective made since it split: the server
            // thread's game, which keeps the scoreboard, checks it when it writes the score (`store_chain`).
            if self.score.board.objective(objective).is_none() {
                return Err(err("arguments.objective.notFound", &[objective]));
            }
            StoreTarget::Score(holders, objective.clone())
        } else if c.has("bossbar") {
            let Some(Arg::Resource(id)) = c.get("id") else {
                return Err(err("command.failed", &[]));
            };
            if !self.bossbar_exists(id) {
                return Err(err("commands.bossbar.unknown", &[id]));
            }
            StoreTarget::Bossbar(id.clone(), c.has("value"))
        } else {
            let r = self.data_ref(c, 0)?;
            let path = match c.get("path") {
                Some(Arg::Str(p)) => {
                    NbtPath::parse(p).map_err(horizon_client::data_cmd::path_error)?
                }
                _ => return Err(err("command.failed", &[])),
            };
            let kind = c
                .literals
                .iter()
                .find(|l| {
                    matches!(
                        l.as_str(),
                        "int" | "float" | "short" | "long" | "double" | "byte"
                    )
                })
                .cloned()
                .unwrap_or_else(|| "int".into());
            let scale = match c.get("scale") {
                Some(Arg::Double(v)) => *v,
                _ => 1.0,
            };
            StoreTarget::Data(r, path, kind, scale)
        };
        self.exec.stores.push(StoreEntry {
            result,
            target,
            parent: s.store,
        });
        Ok(Source {
            store: Some(self.exec.stores.len() as u32 - 1),
            ..s
        })
    }
    /// CommandSourceStack.facing: rotation from the anchor point to `to`.
    fn facing(&self, s: Source, to: [f64; 3]) -> Source {
        let from = self.anchor_position(&s);
        let (dx, dy, dz) = (to[0] - from[0], to[1] - from[1], to[2] - from[2]);
        let horizontal = (dx * dx + dz * dz).sqrt();
        // `CommandSourceStack.facing`: `Mth.atan2` times the folded
        // `Mth.RAD_TO_DEG`, cast to float, then `Mth.wrapDegrees`. The yaw
        // stays in -180..180, so a south-east target is -135 and not 225.
        let pitch = wrap_degrees(-trig::atan2_degrees(dy, horizontal));
        let yaw = wrap_degrees(trig::atan2_degrees(dz, dx) - 90.0);
        Source {
            rot: [yaw, pitch],
            ..s
        }
    }

    // ---- conditions ----------------------------------------------------------

    /// Whether the source stays for `if`/`unless` (`want`), and the count the
    /// numeric conditions report.
    #[inline(never)]
    fn condition(&mut self, condition: &Condition<'_>) -> R<(bool, i32)> {
        let c = condition.context;
        let want = condition.want;
        if c.has("function") {
            return self.condition_function(c, want);
        }
        let (matched, count) = self.condition_matches(condition)?;
        Ok((matched == want, count))
    }
    /// `FallthroughTask.execute`: a fallthrough supplies failure/zero to the
    /// function-condition continuation. Preserve explicit-result decisions
    /// and direct function callbacks.
    fn condition_function(&mut self, c: &Context, want: bool) -> R<(bool, i32)> {
        let Some(Arg::Resource(name)) = c.get("name").cloned() else {
            return Ok((false, 0));
        };
        // The tag stops at its first `return`, the last result; the callback
        // tests only that one (`check.test(result)`).
        let results = self.call_function_ref(&name, None)?;
        Ok(match results.last() {
            None => (false, 0),
            Some(Some(v)) => ((*v != 0) == want, 0),
            Some(None) => (!want, 0),
        })
    }
    /// `ExecuteCommand.isChunkLoaded`: `getChunkNow` (a resident FULL
    /// column) at an entity-ticking loading level, with its entities loaded.
    /// Render light is no part of it: a far forceloaded column reads loaded
    /// before its light job, as vanilla's FULL chunk does.
    fn command_chunk_loaded(&mut self, x: i32, z: i32) -> bool {
        self.streaming.probe_full_column(&self.world, (x, z))
            && self.tickets.propagated_entity_ticking(x, z)
            // Streaming queues the saved tags before making the column resident;
            // spawn_loaded_entities applies them before this chunk's entities run.
            && !self.world.loaded_entities.iter().any(|(key, _)| *key == (x, z))
    }

    fn condition_matches(&mut self, condition: &Condition<'_>) -> R<(bool, i32)> {
        let c = condition.context;
        let flag = |b: bool| (b, i32::from(b));
        if c.has("data") {
            let r = self.data_ref_named(c, 0, "source", false)?;
            let data = self.data_of(&r)?;
            return condition.data_matches(&data);
        }
        if c.has("items") || c.has("slots") {
            return self.condition_items(c);
        }
        if c.has("entity") {
            let Some(Arg::Entity(sel)) = c.get("entities").cloned() else {
                return Ok((false, 0));
            };
            // Picked among every game's entities (region_scatter.rs, `ask_picks`): all of them count, wherever
            // they are.
            let n = match self.pinned(&sel) {
                Some(found) if self.other_games() => found.len(),
                _ => self.select(&sel).len(),
            } as i32;
            return Ok((n > 0, n));
        }
        if c.has("loaded") {
            let p = self
                .coords(c, "pos")
                .map(|co| co.block(self.source_position(), self.source_rotation()));
            let dimension = self.command_source.map_or(self.dim, |s| s.dimension);
            return Ok(flag(
                dimension == self.dim
                    && p.is_some_and(|p| self.command_chunk_loaded(p[0] >> 4, p[2] >> 4)),
            ));
        }
        if c.has("dimension") {
            let dimension = self.command_source.map_or(self.dim, |s| s.dimension);
            return Ok(flag(matches!(c.get("dimension"), Some(Arg::Resource(d))
                if d.as_str() == dimension.id())));
        }
        if c.has("block") {
            let p = self.block_pos_arg(c, "pos")?;
            let Some(Arg::Block(b)) = c.get("block").cloned() else {
                return Ok((false, 0));
            };
            return Ok(flag(self.block_matches(&b, p)));
        }
        if c.has("biome") {
            let p = self.block_pos_arg(c, "pos")?;
            let Some(Arg::Resource(want_biome)) = c.get("biome").cloned() else {
                return Ok((false, 0));
            };
            let name = self.biome_name_at_block(p);
            return Ok(flag(
                name.is_some_and(|n| self.biome_matches(&want_biome, &n)),
            ));
        }
        if c.has("score") {
            return self.condition_score(c).map(flag);
        }
        if c.has("blocks") {
            return self.condition_blocks(c);
        }
        if c.has("stopwatch") {
            return self.condition_stopwatch(c).map(flag);
        }
        if c.has("predicate") {
            let Some(Arg::Resource(id)) = c.get("predicate").cloned() else {
                return Ok((false, 0));
            };
            return Ok(flag(self.check_predicate(&id)?));
        }
        Ok((false, 0))
    }
    fn condition_stopwatch(&mut self, c: &Context) -> R<bool> {
        let Some(Arg::Resource(id)) = c.get("id").cloned() else {
            return Ok(false);
        };
        let Some(Arg::DoubleRange((lo, hi))) = c.get("range").cloned() else {
            return Ok(false);
        };
        let Some(t) = self.score.stopwatches.elapsed_seconds(&id) else {
            return Err(err("commands.stopwatch.does_not_exist", &[&id]));
        };
        Ok(lo.is_none_or(|l| t >= l) && hi.is_none_or(|h| t <= h))
    }
    fn condition_score(&mut self, c: &Context) -> R<bool> {
        let target = self.score_holder_names(c, "target", false)?;
        let Some(Arg::Str(to)) = c.get("targetObjective").cloned() else {
            return Ok(false);
        };
        if self.score.board.objective(&to).is_none() {
            return Err(err("arguments.objective.notFound", &[&to]));
        }
        if c.has("matches") {
            let Some(Arg::IntRange((lo, hi))) = c.get("range") else {
                return Ok(false);
            };
            let Some(a) = target
                .first()
                .and_then(|t| self.score.board.score(t, &to))
                .map(|s| s.value)
            else {
                return Ok(false);
            };
            return Ok(lo.is_none_or(|l| a >= l) && hi.is_none_or(|h| a <= h));
        }
        let source = self.score_holder_names(c, "source", false)?;
        let Some(Arg::Str(so)) = c.get("sourceObjective").cloned() else {
            return Ok(false);
        };
        if self.score.board.objective(&so).is_none() {
            return Err(err("arguments.objective.notFound", &[&so]));
        }
        let Some(a) = target
            .first()
            .and_then(|t| self.score.board.score(t, &to))
            .map(|s| s.value)
        else {
            return Ok(false);
        };
        let Some(b) = source
            .first()
            .and_then(|t| self.score.board.score(t, &so))
            .map(|s| s.value)
        else {
            return Ok(false);
        };
        let op = c.literals.last().map_or("", String::as_str);
        Ok(match op {
            "=" => a == b,
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            ">=" => a >= b,
            _ => false,
        })
    }
    /// `if blocks`: the region at `start..end` equals the one at `destination`.
    fn condition_blocks(&mut self, c: &Context) -> R<(bool, i32)> {
        let (a, b, d) = (
            self.block_pos_arg(c, "start")?,
            self.block_pos_arg(c, "end")?,
            self.block_pos_arg(c, "destination")?,
        );
        let masked = c.has("masked");
        let lo = [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])];
        let hi = [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
        let area = i64::from(hi[0] - lo[0] + 1)
            * i64::from(hi[1] - lo[1] + 1)
            * i64::from(hi[2] - lo[2] + 1);
        if area > 32768 {
            return Err(err("commands.execute.blocks.toobig", &[&32768, &area]));
        }
        let offset = [d[0] - lo[0], d[1] - lo[1], d[2] - lo[2]];
        let mut count = 0;
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    let src = self.world.block(x, y, z);
                    if masked && src == self.world.air {
                        continue;
                    }
                    let (dx, dy, dz) = (x + offset[0], y + offset[1], z + offset[2]);
                    if src != self.world.block(dx, dy, dz) {
                        return Ok((false, 0));
                    }
                    let (se, de) = (
                        self.world.block_entities.get(&(x, y, z)),
                        self.world.block_entities.get(&(dx, dy, dz)),
                    );
                    if let Some(se) = se {
                        let name = self.data_block_name([x, y, z]);
                        let Some(de) = de else {
                            return Ok((false, 0));
                        };
                        let st =
                            horizon_client::save::block_entity_encode::encode((0, 0, 0), se, &name);
                        let dt =
                            horizon_client::save::block_entity_encode::encode((0, 0, 0), de, &name);
                        if st != dt {
                            return Ok((false, 0));
                        }
                    }
                    count += 1;
                }
            }
        }
        Ok((true, count))
    }
    /// The stored biome id `LevelReader.getBiome(BlockPos)` reads at `p`.
    /// A section holding a biome per block (26.4's `ChunkAccess.getBiome`)
    /// is read at the block itself. A quart section still applies
    /// `BiomeManager.getBiome`'s zoom to pick among the eight quart cells
    /// around the block. None where the needed chunk isn't loaded.
    pub(in crate::game) fn zoomed_biome_id(&self, p: [i32; 3]) -> Option<u16> {
        let [x, y, z] = p;
        let chunk = self.world.chunks.get(&(x >> 4, z >> 4))?;
        if chunk.block_biomes_at_y(y) {
            return Some(chunk.biome(x, y, z));
        }
        let at = horizon_core::position::BlockPos::new(x, y, z);
        if horizon_core::biome::BiomeZoom::stays_in_column(at) {
            let max_y = chunk.min_y() + chunk.sections.len() as i32 * 16 - 1;
            if let Some(biome) = chunk.uniform_zoomed_biome_y(y, chunk.min_y(), max_y) {
                return Some(biome);
            }
        }
        let [qx, qy, qz] = self.streaming.biome_zoom.quart_at_block(at).map(|q| q << 2);
        Some(
            self.world
                .chunks
                .get(&(qx >> 4, qz >> 4))?
                .biome(qx, qy, qz),
        )
    }
    /// The biome name at a block position, as `LevelReader.getBiome` zooms it.
    pub(in crate::game) fn biome_name_at_block(&self, p: [i32; 3]) -> Option<String> {
        let id = self.zoomed_biome_id(p)?;
        // The world's table (`world_biomes!`): a packed biome's id is past
        // the built-in list, and `Biomes::get` would clamp it to the last
        // vanilla one.
        Some(world_biomes!(self).get(id).name.clone())
    }
    /// A biome id or `#tag` matched against a biome name.
    pub(in crate::game) fn biome_matches(&self, wanted: &str, biome: &str) -> bool {
        match wanted.strip_prefix('#') {
            Some(tag) => self.biome_tag_has(tag, biome),
            None => wanted == biome,
        }
    }
    /// Resolve a biome tag once when the same predicate is applied to many blocks.
    pub(in crate::game) fn biome_filter<'a>(
        &'a self,
        wanted: &'a str,
    ) -> impl Fn(&str) -> bool + 'a {
        let tag_matches = wanted
            .strip_prefix('#')
            .map(|tag| self.biome_tag_filter(tag));
        move |biome| match &tag_matches {
            Some(matches) => matches(biome),
            None => wanted == biome,
        }
    }

    fn biome_tag_has(&self, tag: &str, biome: &str) -> bool {
        self.biome_tag_filter(tag)(biome)
    }

    /// Resolve nested pack tags, falling back to the built-in table for unknown tags.
    fn biome_tag_filter<'a>(&'a self, tag: &'a str) -> impl Fn(&str) -> bool + 'a {
        let entries = self.tag_entries("worldgen/biome", tag);
        move |biome| {
            entries.iter().any(|id| id == biome)
                || (entries.is_empty() && self.res.mob_data().biome_has(tag, biome))
        }
    }
}

/// `LivingEntity`, the only owners `EntityReference.getLivingEntity` resolves:
/// a marker or a display with that UUID is none.
fn is_living(target: &Target) -> bool {
    matches!(
        target,
        Target::Player | Target::Guest(_) | Target::Mob(_) | Target::Stand(_) | Target::Dragon(_)
    )
}

/// Whether `uuid` is the player in place (`Target::Player`): during a guest's turn that is the guest, not the
/// level's own player (the world owner), whom `Level.getEntity(UUID)` finds only while they are in the level.
fn is_player_in_place(
    uuid: [i32; 4],
    acting: Option<u128>,
    level_player: Option<[i32; 4]>,
) -> bool {
    match acting {
        Some(guest) => horizon_client::lan::playerdata::ints_uuid(uuid) == guest,
        None => Some(uuid) == level_player,
    }
}

#[cfg(test)]
#[path = "execute_facing_tests.rs"]
mod execute_facing_tests;

#[cfg(test)]
#[path = "execute_levels_tests.rs"]
mod execute_levels_tests;

#[cfg(test)]
#[path = "execute_relation_tests.rs"]
mod execute_relation_tests;

#[cfg(test)]
mod tests {
    use super::is_player_in_place;
    use horizon_client::lan::playerdata::ints_uuid;

    #[test]
    fn data_condition_counts_each_sources_current_matches() {
        use horizon_command::{Registries, vanilla};
        use horizon_core::nbt::parse_snbt_fully;

        let parsed = vanilla::game_dispatcher().parse(
            r#"execute if data entity @s "a.b"[{id:1}].values[]"#,
            &Registries {
                permission: 4,
                ..Registries::default()
            },
        );
        assert_eq!(parsed.error(), None);
        let condition = super::Condition {
            context: parsed.context.last_child(),
            want: true,
            path: Default::default(),
        };
        for (snbt, expected) in [
            (
                r#"{"a.b":[{id:1,values:[3,4]},{id:2,values:[5]}]}"#,
                (true, 2),
            ),
            (r#"{"a.b":[{id:2,values:[5]}]}"#, (false, 0)),
            (r#"{"a.b":[{id:1,values:[6]}]}"#, (true, 1)),
        ] {
            let data = parse_snbt_fully(snbt).unwrap();
            assert_eq!(condition.data_matches(&data).unwrap(), expected);
        }
    }

    const OWNER: [i32; 4] = [0, 0, 0, 12];
    const GUEST: [i32; 4] = [0, 0, 0, 13];

    /// A owns the world, B is a guest: the sequence of one command each way.
    #[test]
    fn the_owners_uuid_is_not_the_guest_in_place() {
        // A's own command, or the single-player one: no guest in place, the level's player is.
        assert!(is_player_in_place(OWNER, None, Some(OWNER)));
        assert!(!is_player_in_place(GUEST, None, Some(OWNER)));
        // B's turn: only B is in place, the owner's UUID names someone else.
        let b = Some(ints_uuid(GUEST));
        assert!(is_player_in_place(GUEST, b, Some(OWNER)));
        assert!(!is_player_in_place(OWNER, b, Some(OWNER)));
        // A's own turn as a guest of an integrated server.
        let a = Some(ints_uuid(OWNER));
        assert!(is_player_in_place(OWNER, a, Some(OWNER)));
        assert!(!is_player_in_place(GUEST, a, Some(OWNER)));
        // No level player at all (a dedicated server): nobody is in place without a guest.
        assert!(!is_player_in_place(OWNER, None, None));
    }
}

#[cfg(test)]
fn command_game(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'_> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game
}

#[cfg(test)]
fn command_messages(game: &mut Game<'_>, command: &str) -> (bool, Vec<Text>) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    (ok, game.chat_capture.take().unwrap_or_default())
}

#[cfg(test)]
fn say(game: &mut Game<'_>, command: &str) -> (bool, Vec<String>) {
    let (ok, said) = command_messages(game, command);
    (ok, said.iter().map(Text::plain).collect())
}

#[cfg(test)]
mod loaded_condition_tests {
    use super::*;
    use horizon_client::ticket_levels::Sources;

    /// `1` when the `if`/`unless loaded` at `pos` ran the set, `-99` when it did not.
    fn loaded_score(game: &mut Game<'_>, pos: &str, sign: &str) -> i32 {
        assert!(game.run_command("scoreboard players set #s loadedtest -99"));
        // The execute itself reports failure when its condition skips the set;
        // the score is the outcome.
        game.run_command(&format!(
            "execute {sign} loaded {pos} run scoreboard players set #s loadedtest 1"
        ));
        game.score.board.score("#s", "loadedtest").unwrap().value
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_reads_chunk_status_not_render_light() {
        let mut resources = None;
        let mut game = command_game(&mut resources);
        assert!(game.run_command("scoreboard objectives add loadedtest dummy"));
        // Resident FULL columns along the ticket edges below, none of them
        // render-lit: chunk (0, 0) is the fixture's, the far forced chunk
        // (364, 256) and the block-ticking-only (2, 0) are added here.
        for &(x, z) in &[(364, 256), (2, 0)] {
            game.world.chunks.insert(
                (x, z),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(x, z)),
            );
        }
        for &(x, z) in &[(0, 0), (364, 256), (2, 0)] {
            assert!(
                game.world.chunks.contains_key(&(x, z)),
                "({x}, {z}) resident"
            );
            assert!(
                !game.streaming.is_lit(x, z),
                "({x}, {z}) unlit by render streaming"
            );
        }
        // The player holds (0, 0) entity-ticking at view distance 1, so
        // (2, 0) is only block-ticking. Both forced chunks are entity-ticking;
        // (400, 256) was never generated, so it has no resident column.
        game.tickets.update(Some(Sources {
            players: vec![(0, 0)],
            forced: vec![(364, 256), (400, 256)],
            view_distance: 1,
            simulation_distance: 1,
            ..Default::default()
        }));
        // A resident entity-ticking column reads loaded with no render light.
        assert_eq!(loaded_score(&mut game, "5832 200 4104", "if"), 1);
        assert_eq!(loaded_score(&mut game, "5832 200 4104", "unless"), -99);
        assert_eq!(loaded_score(&mut game, "8 200 8", "if"), 1);
        assert_eq!(loaded_score(&mut game, "8 200 8", "unless"), -99);
        // Resident but only block-ticking: not loaded.
        assert_eq!(loaded_score(&mut game, "40 200 8", "if"), -99);
        assert_eq!(loaded_score(&mut game, "40 200 8", "unless"), 1);
        // Ticketed entity-ticking but not generated: not loaded.
        assert_eq!(loaded_score(&mut game, "6408 200 4104", "if"), -99);
        assert_eq!(loaded_score(&mut game, "6408 200 4104", "unless"), 1);
        // Saved entities queued but not yet applied: not loaded, until applied.
        game.world.loaded_entities.push(((364, 256), vec![]));
        assert_eq!(loaded_score(&mut game, "5832 200 4104", "if"), -99);
        assert_eq!(loaded_score(&mut game, "5832 200 4104", "unless"), 1);
        game.spawn_loaded_entities();
        assert_eq!(loaded_score(&mut game, "5832 200 4104", "if"), 1);
        assert_eq!(loaded_score(&mut game, "5832 200 4104", "unless"), -99);
    }

    /// A column forced in another level reaches `ENTITY_TICKING` when that level's next tick
    /// propagates its tickets, so `execute in <level> if loaded` right after the `forceload add`
    /// fails, as vanilla's does.
    #[test]
    #[ignore = "daily"]
    fn loaded_in_another_level_waits_for_the_ticket_propagation() {
        let mut resources = None;
        let mut game = command_game(&mut resources);
        assert!(game.run_command("scoreboard objectives add loadedtest dummy"));
        assert!(game.run_command("execute in minecraft:the_nether run forceload add 0 0"));
        assert!(game.run_command("scoreboard players set #s loadedtest -99"));
        game.run_command(
            "execute in minecraft:the_nether if loaded 8 100 8 run scoreboard players set #s loadedtest 1",
        );
        assert_eq!(
            game.score.board.score("#s", "loadedtest").unwrap().value,
            -99
        );
    }
}

#[cfg(test)]
mod passenger_relation_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_core::position::BlockPos;

    fn actor(i: usize) -> String {
        format!("00000096-0000-0002-0000-{i:012x}")
    }
    fn value(game: &Game<'_>, i: usize, objective: &str) -> i32 {
        game.score.board.score(&actor(i), objective).unwrap().value
    }
    fn reset_scores(game: &mut Game<'_>) {
        for (objective, n) in [("h150u", 0), ("h150ur", 91), ("h150us", 17)] {
            for i in 1..=10 {
                assert!(game.run_command(&format!(
                    "scoreboard players set {} {objective} {n}",
                    actor(i)
                )));
            }
        }
    }

    fn vehicle(game: &mut Game<'_>, child: usize, parent: usize) {
        assert!(game.run_command("scoreboard players set #r h150u 91"));
        assert!(game.run_command("scoreboard players set #s h150u 17"));
        assert!(game.run_command(&format!(
            "execute store result score #r h150u store success score #s h150u as {} on vehicle if entity @s[nbt={{UUID:[I;150,2,0,{parent}]}}]", actor(child)
        )));
        assert_eq!(game.score.board.score("#r", "h150u").unwrap().value, 1);
        assert_eq!(game.score.board.score("#s", "h150u").unwrap().value, 1);
    }
    #[test]
    #[ignore = "daily"]
    fn h150_actual_registered_passengers_select_direct_live_mob_and_boat_children() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            for objective in ["h150u", "h150ur", "h150us"] {
                assert!(game.run_command(&format!("scoreboard objectives add {objective} dummy")));
            }
            let clock = game.world.game_time;
            // 1->2->3 is a nested mob tree; 4->5 a boat; 6->7,8 two direct children.
            let kinds = [
                "cow", "pig", "chicken", "oak_boat", "cow", "cow", "pig", "chicken", "pig", "cow",
            ];
            let mut ids = Vec::new();
            for (offset, kind) in kinds.into_iter().enumerate() {
                let i = offset + 1;
                let extra = if kind == "oak_boat" {
                    ""
                } else {
                    ",NoAI:1b,Health:1f"
                };
                assert!(game.run_command(&format!(
                "summon {kind} 8.5 200 8.5 {{UUID:[I;150,2,0,{i}],Tags:[\"h150u\"],NoGravity:1b,Silent:1b,Motion:[0d,0d,0d]{extra}}}"
            )));
                let words = [150, 2, 0, i as i32];
                let id = *game
                    .persist
                    .uuids
                    .iter()
                    .find(|(_, u)| **u == words)
                    .unwrap()
                    .0;
                let target = if kind == "oak_boat" {
                    Target::Boat(id)
                } else {
                    Target::Mob(id)
                };
                assert_eq!(game.target_type(target), format!("minecraft:{kind}"));
                assert_eq!(game.target_position(target), Some([8.5, 200.0, 8.5]));
                let saved = game.command_target_nbt(target).unwrap();
                assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(words.to_vec())));
                if kind != "oak_boat" {
                    assert_eq!(saved.get("Health"), Some(&Tag::Float(1f32.to_bits())));
                    assert_eq!(saved.get("NoAI"), Some(&Tag::Byte(1)));
                }
                assert!(game.world.loaded(8, 8));
                assert!(game.run_command("execute if block 8 199 8 stone"));
                // Membership must come from runtime links; no retained Passengers body remains.
                game.persist.raw.remove(&id);
                ids.push(id);
            }
            for (child, parent) in [(2, 1), (3, 2), (5, 4), (7, 6), (8, 6)] {
                if child == 8 {
                    // Normal admission refuses the cow's second passenger; /ride forces it.
                    assert!(!game.start_riding_target(
                        Target::Mob(ids[child - 1]),
                        Target::Mob(ids[parent - 1]),
                        false,
                    ));
                }
                assert!(game.run_command(&format!(
                    "ride {} mount {}",
                    actor(child),
                    actor(parent)
                )));
                assert_eq!(
                    game.mobs
                        .iter()
                        .find(|m| m.id == ids[child - 1])
                        .unwrap()
                        .extra
                        .mount,
                    Some(ids[parent - 1])
                );
                vehicle(game, child, parent);
            }
            let mut failures = Vec::new();
            for (phase, parent, depth, selected) in [
                ("direct", 1, 1, vec![2]),
                ("nested", 1, 2, vec![3]),
                ("boat", 4, 1, vec![5]),
                ("multiple", 6, 1, vec![7, 8]),
                ("empty", 9, 1, vec![]),
            ] {
                reset_scores(game);
                let nested = if depth == 2 { " on passengers" } else { "" };
                game.cmds.results = Some(Vec::new());
                game.chat_capture = Some(Vec::new());
                assert!(game.run_command(&format!(
                "execute as {} on passengers{nested} store result score @s h150ur store success score @s h150us run scoreboard players add @s h150u 1", actor(parent)
            )));
                let callbacks = game.cmds.results.take().unwrap();
                let messages: Vec<_> = game
                    .chat_capture
                    .take()
                    .unwrap()
                    .iter()
                    .map(|t| t.plain())
                    .collect();
                println!("H150 actual {phase}: callbacks={callbacks:?}, feedback={messages:?}");
                let expected = vec![(true, 1); selected.len()];
                if selected.is_empty() {
                    assert_eq!(callbacks, expected, "independent empty parent callback");
                } else if callbacks != expected {
                    failures.push(format!("{phase} callbacks {callbacks:?} != {expected:?}"));
                }
                for i in 1..=10 {
                    let yes = selected.contains(&i);
                    let got = (
                        value(game, i, "h150u"),
                        value(game, i, "h150ur"),
                        value(game, i, "h150us"),
                    );
                    let want = if yes { (1, 1, 1) } else { (0, 91, 17) };
                    if phase == "empty" || !yes {
                        assert_eq!(
                            got, want,
                            "independent empty/unrelated/no-descendant control: {phase} {i}"
                        );
                    } else if got != want {
                        failures.push(format!("{phase} {i}: {got:?} != {want:?}"));
                    }
                }
            }
            assert!(game.run_command(&format!("ride {} dismount", actor(2))));
            assert_eq!(
                game.mobs
                    .iter()
                    .find(|m| m.id == ids[1])
                    .unwrap()
                    .extra
                    .mount,
                None
            );
            vehicle(game, 3, 2);
            for phase in ["dismounted", "remounted"] {
                if phase == "remounted" {
                    assert!(game.run_command(&format!("ride {} mount {}", actor(2), actor(1))));
                    vehicle(game, 2, 1);
                }
                reset_scores(game);
                assert!(game.run_command(&format!(
                "execute as {} on passengers store result score @s h150ur store success score @s h150us run scoreboard players add @s h150u 1", actor(1)
            )));
                for i in [1, 2, 3, 10] {
                    let got = (
                        value(game, i, "h150u"),
                        value(game, i, "h150ur"),
                        value(game, i, "h150us"),
                    );
                    let want = if phase == "remounted" && i == 2 {
                        (1, 1, 1)
                    } else {
                        (0, 91, 17)
                    };
                    if phase == "dismounted" || i != 2 {
                        assert_eq!(
                            got, want,
                            "independent dismount/unrelated control: {phase} {i}"
                        );
                    } else if got != want {
                        failures.push(format!("{phase} {i}: {got:?} != {want:?}"));
                    }
                }
            }
            assert_eq!(game.world.game_time, clock, "zero actual observation ticks");
            assert!(
                failures.is_empty(),
                "actual registered direct passenger branch/callback/store failures: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod terminal_fork_tests {
    use super::Game;
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    fn capture(game: &mut Game<'_>, command: &str) -> (Vec<String>, Vec<(bool, i32)>) {
        game.chat_capture = Some(Vec::new());
        game.cmds.results = Some(Vec::new());
        game.as_console(|g| g.run_command(command));
        let messages = game
            .chat_capture
            .take()
            .unwrap()
            .iter()
            .map(|t| t.plain())
            .collect();
        (messages, game.cmds.results.take().unwrap())
    }

    #[test]
    #[ignore = "daily"]
    fn terminal_conditions_keep_the_fork_state_and_callbacks() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(std::env::current_dir().unwrap().join("game"));
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        let mut chunk = Chunk::empty(0, 0);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone.0);
            }
        }
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("scoreboard objectives add h147 dummy"));
        assert!(game.run_command("scoreboard players set zero h147 0"));
        for n in [1, 2] {
            assert!(game.run_command(&format!("summon pig {} 200 4.5 {{UUID:[I;147,0,0,{n}],Health:10f,NoAI:1b,NoGravity:1b,Tags:[\"h147\"]}}", n as f64 + 0.5)));
            assert!(
                game.mobs
                    .iter()
                    .any(|m| game.persist.uuids.get(&m.id) == Some(&[147, 0, 0, n])
                        && m.kind.id == "minecraft:pig"
                        && m.health == 10.0)
            );
        }
        let time = game.world.game_time;
        let a = "00000093-0000-0000-0000-000000000001";
        let positive = capture(
            &mut game,
            &format!("execute as {a} if score zero h147 matches 0"),
        );
        assert_eq!(positive.0.len(), 1);
        assert_eq!(positive.1, vec![(true, 1)]);
        let direct = capture(&mut game, "execute if score zero h147 matches 1");
        assert_eq!(direct.0.len(), 1);
        assert_eq!(direct.1, vec![(false, 0)]);
        for tail in [
            format!("as {a} if score zero h147 matches 1"),
            format!("at {a} if block ~ ~-1 ~ air"),
            format!("as {a} if score zero h147_missing matches 1"),
        ] {
            assert!(game.run_command("scoreboard players set result h147 -99"));
            assert!(game.run_command("scoreboard players set success h147 -99"));
            let (messages, callbacks) = capture(
                &mut game,
                &format!(
                    "execute store result score result h147 store success score success h147 {tail}"
                ),
            );
            assert_eq!(callbacks, vec![(false, 0)]);
            assert_eq!(
                game.score.board.score("result", "h147").map(|s| s.value),
                Some(0)
            );
            assert_eq!(
                game.score.board.score("success", "h147").map(|s| s.value),
                Some(0)
            );
            assert!(messages.is_empty(), "forked terminal error: {messages:?}");
        }
        let many = capture(
            &mut game,
            "execute as @e[type=pig,tag=h147] if score zero h147 matches 1",
        );
        assert!(many.0.is_empty());
        assert_eq!(many.1, vec![(false, 0), (false, 0)]);
        let missing = capture(&mut game, "execute if score zero h147_missing matches 1");
        assert_eq!(missing.0.len(), 1);
        assert_eq!(missing.1, vec![(false, 0)]);
        let empty = capture(
            &mut game,
            "execute as @e[tag=h147_none] if score zero h147 matches 1",
        );
        assert!(empty.0.is_empty() && empty.1.is_empty());
        assert_eq!(game.world.game_time, time);
    }
}

#[cfg(test)]
mod conditional_feedback_key_tests {
    use super::*;

    fn key(game: &mut Game<'_>, command: &str) -> (bool, Vec<Option<String>>) {
        let (ok, said) = command_messages(game, command);
        (
            ok,
            said.iter()
                .map(|t| t.translation_key().map(str::to_owned))
                .collect(),
        )
    }

    /// `ExecuteCommand`: `if entity|data|items|slots|blocks` answer
    /// `pass_count` (`createNumericConditionalHandler`, `checkIfRegions`);
    /// `unless` and every other test (`if block`, `if score`, ...) answer `pass`.
    #[test]
    #[ignore = "daily"]
    fn terminal_conditions_answer_with_the_vanilla_key() {
        let mut resources = None;
        let mut game = command_game(&mut resources);
        assert!(game.run_command("fill 0 99 0 3 99 3 stone"));
        assert!(game.run_command("summon minecraft:pig 1 100 1"));
        for (command, want) in [
            (
                "execute if block 1 99 1 stone",
                "commands.execute.conditional.pass",
            ),
            (
                "execute unless block 1 98 1 stone",
                "commands.execute.conditional.pass",
            ),
            (
                "execute if entity @e[type=pig]",
                "commands.execute.conditional.pass_count",
            ),
            (
                "execute unless entity @e[type=cow]",
                "commands.execute.conditional.pass",
            ),
        ] {
            let (ok, said) = key(&mut game, command);
            assert!(ok, "{command}: {said:?}");
            assert_eq!(said, vec![Some(want.to_owned())], "{command}");
        }
    }
}

#[cfg(test)]
mod score_condition_tests {
    use super::*;

    /// `checkScore` resolves the source holder and objective before it reads
    /// the target's score, so a terminal condition names the bad objective
    /// even when the target has no score at all.
    #[test]
    #[ignore = "daily"]
    fn an_unknown_source_objective_fails_a_terminal_condition() {
        let mut resources = None;
        let mut game = command_game(&mut resources);
        assert!(game.run_command("scoreboard objectives add a dummy"));
        for sign in ["if", "unless"] {
            let (ok, said) = say(
                &mut game,
                &format!("execute {sign} score zero a = zero nope"),
            );
            assert!(!ok, "{sign}: {said:?}");
            assert!(
                said.iter().any(|m| m.contains("nope")),
                "{sign}: the source objective is named: {said:?}"
            );
        }
    }

    /// A non-terminal `if`/`unless` is a fork: its error is silent and its
    /// source is dropped (`CommandSourceStack.handleError` with `forked`), so
    /// `unless` does not run the branch either.
    #[test]
    #[ignore = "daily"]
    fn an_unknown_source_objective_drops_a_forked_condition_silently() {
        let mut resources = None;
        let mut game = command_game(&mut resources);
        assert!(game.run_command("scoreboard objectives add a dummy"));
        for sign in ["if", "unless"] {
            let (ok, said) = say(
                &mut game,
                &format!("execute {sign} score zero a = zero nope run say hi"),
            );
            assert!(ok, "{sign}: {said:?}");
            assert!(said.is_empty(), "{sign}: {said:?}");
        }
    }
}

#[cfg(test)]
mod stopwatch_condition_tests {
    use super::*;

    /// `ExecuteCommand.checkStopwatch` reads the id, throws when the stopwatch
    /// is missing and tests the elapsed seconds against the range. The
    /// condition is recognised by its `stopwatch` literal, not by the argument
    /// names `id` and `range`.
    #[test]
    #[ignore = "daily"]
    fn an_existing_stopwatch_matches_its_range_and_a_missing_one_errors() {
        let mut resources = None;
        let mut game = command_game(&mut resources);
        assert!(game.run_command("stopwatch create foo"));
        let (ok, said) = say(&mut game, "execute if stopwatch foo 0.. run say in-range");
        assert!(
            ok && said.len() == 1 && said[0].ends_with("in-range"),
            "{said:?}"
        );
        let (ok, said) = say(
            &mut game,
            "execute unless stopwatch foo 0.. run say not-range",
        );
        assert!(ok && said.is_empty(), "{said:?}");
        // The range is read too: a minute has not passed since the creation.
        let (ok, said) = say(&mut game, "execute if stopwatch foo 60.. run say early");
        assert!(ok && said.is_empty(), "{said:?}");
        // A terminal condition throws; a fork drops its source silently.
        let (ok, said) = say(&mut game, "execute if stopwatch nope 0..");
        assert!(!ok, "a missing stopwatch is an error: {said:?}");
        assert!(said.iter().any(|m| m.contains("nope")), "{said:?}");
        for sign in ["if", "unless"] {
            let (ok, said) = say(
                &mut game,
                &format!("execute {sign} stopwatch nope 0.. run say hi"),
            );
            assert!(ok, "{sign}: {said:?}");
            assert!(said.is_empty(), "{sign}: {said:?}");
        }
    }
}
