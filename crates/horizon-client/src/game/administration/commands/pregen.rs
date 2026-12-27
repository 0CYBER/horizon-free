//! `/pregen`, Horizon's own command: generate, light and save every chunk of a
//! square or a circle ahead of the players (docs/pregeneration.md).
//!
//! The task runner lives beside `horizon-client` in `horizon-pregen-runner`, registered by
//! `horizon-mod-host` before `horizon_client::entry::prepare()` through
//! [`horizon_hooks::pregen`]; this module holds only the engine state (`dim` and `Pregen`),
//! adapter, and shared chunk-pumping loop.
use super::{CommandError, Context, Dim, Game, R};
use horizon_client::{
    lan::data::component_nbt,
    pregen::{Pregen, Shape},
    text::{self, Text},
};
use horizon_hooks::pregen::{Action, Host, Message, Outcome, StallReport, Task};
use horizon_protocol::packets::play::{self, Clientbound as C};
use std::time::{Duration, Instant};

/// The engine-owned state of a running `/pregen` task, paired with the runner's `Task`.
pub(in crate::game) struct PregenState {
    dim: Dim,
    plan: Pregen,
    task: Box<dyn Task>,
}

fn failure(message: &str) -> CommandError {
    CommandError::new(Text::literal(message))
}

struct PregenHost<'a, 'b> {
    game: &'a mut Game<'b>,
    dim: Dim,
    plan: &'a mut Pregen,
}

impl Host for PregenHost<'_, '_> {
    fn dim_id(&self) -> &str {
        self.dim.id()
    }

    fn in_task_dim(&self) -> bool {
        self.game.dim == self.dim
    }

    fn done(&self) -> u64 {
        self.plan.done
    }

    fn total(&self) -> u64 {
        self.plan.total
    }

    fn advance(&mut self) -> bool {
        let (streaming, chunks) = (&self.game.streaming, &self.game.world.chunks);
        let moved = self.plan.advance(|x, z| {
            streaming.is_lit(x, z)
                && chunks
                    .get(&(x, z))
                    .is_some_and(|c| c.postprocess.is_empty())
        });
        if moved && let Some(passed) = self.plan.passed() {
            streaming.forget_samples_of(&passed);
        }
        // An aliased level's starts also reach the chunks across its edges. While regions hold part
        // of the level, their chunks are not seen here: a later pass names these starts again.
        if moved
            && !chunks.alias().is_some()
            && let Some(swept) =
                (self.plan).take_swept(chunks.keys().copied().chain(streaming.columns_begun()))
            && streaming.own.is_none()
            && streaming.lent.is_none()
        {
            // A loaded chunk's starts stay: players may be near it, and it may not be saved.
            streaming.forget_starts_of(&|x, z| swept(x, z) && !chunks.contains_key(&(x, z)));
        }
        moved
    }

    fn sync_band(&mut self) {
        self.game.streaming.set_band(self.plan.band());
    }

    fn release_band(&mut self) {
        self.game.release_pregen_band(self.dim);
    }

    fn finished(&self) -> bool {
        self.plan.finished()
    }

    fn first_row(&self) -> Vec<(i32, i32)> {
        self.plan.first_row()
    }

    fn unstick_row(&mut self, row: &[(i32, i32)]) -> StallReport {
        let waiting = row
            .iter()
            .filter(|k| {
                self.game
                    .world
                    .chunks
                    .get(k)
                    .is_some_and(|c| !c.postprocess.is_empty())
            })
            .count();
        let [missing, lighting, unlit] =
            self.game.streaming.unstick_light(&mut self.game.world, row);
        StallReport {
            missing,
            lighting,
            unlit,
            waiting,
            stages: format!("{:?}", self.game.streaming.stages()),
        }
    }

    fn warn(&mut self, message: &str) {
        log::warn!("{message}");
    }

    fn feedback(&mut self, message: &str) {
        self.game.feedback(Text::literal(message));
    }

    fn report(&mut self, owner: Option<u32>, message: Message) {
        let mut text = Text::literal(message.text);
        if message.done {
            text = text.with_color(text::GREEN);
        }
        self.game.pregen_report(owner, text);
    }
}

impl Game<'_> {
    /// The command source can be in a different level from the running task.
    fn release_pregen_band(&mut self, dim: Dim) {
        if self.dim == dim {
            self.streaming.set_band(None);
        } else if let Some(streaming) = self.levels.parked_streaming_of_mut(dim.id()) {
            streaming.set_band(None);
        }
    }

    pub(super) fn cmd_pregen(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let action = match id {
            "pregen.start" => {
                if self.cmds.pregen.is_some() {
                    return Err(failure(
                        "Pregeneration is already running: /pregen cancel stops it",
                    ));
                }
                let radius = Self::int(ctx, "radius").unwrap_or(0);
                let circle = ctx.literals.iter().any(|l| l == "circle");
                let center = if ctx.get("center").is_some() {
                    self.column_arg(ctx, "center")?
                } else {
                    let p = self.source_position();
                    [p[0].floor() as i32, p[2].floor() as i32]
                };
                Action::Start {
                    center,
                    radius,
                    circle,
                    owner: self.lan_acting,
                }
            }
            "pregen.pause" => Action::Pause,
            "pregen.continue" => Action::Continue,
            "pregen.cancel" => Action::Cancel,
            _ => Action::Status,
        };
        if let Some(mut state) = self.cmds.pregen.take() {
            let outcome = {
                let mut host = PregenHost {
                    game: self,
                    dim: state.dim,
                    plan: &mut state.plan,
                };
                state.task.command(action, &mut host)
            };
            match outcome {
                Ok(Outcome::Keep(value)) => {
                    self.cmds.pregen = Some(state);
                    Ok(value)
                }
                Ok(Outcome::Remove(value)) => Ok(value),
                Err(message) => {
                    self.cmds.pregen = Some(state);
                    Err(failure(&message))
                }
            }
        } else {
            let Some(runner) = horizon_hooks::pregen::get() else {
                return Err(failure("Pregeneration runner is not registered"));
            };
            let Action::Start {
                center: [x, z],
                radius,
                circle,
                ..
            } = action
            else {
                return Err(failure("No pregeneration is running"));
            };
            let dim = self.dim;
            let shape = if circle { Shape::Circle } else { Shape::Square };
            let mut plan = Pregen::new((x >> 4, z >> 4), radius >> 4, shape);
            let started = {
                let mut host = PregenHost {
                    game: self,
                    dim,
                    plan: &mut plan,
                };
                runner.start(action, &mut host)
            };
            let (task, total) = started.map_err(|message| failure(&message))?;
            self.cmds.pregen = Some(PregenState { dim, plan, task });
            Ok(total)
        }
    }

    /// Move the task's band past the rows that are lit and hand it to the
    /// level's streaming, and report the progress now and then. Runs before
    /// each streaming update of the level in place.
    pub(in crate::game) fn tick_pregen(&mut self) {
        let Some(mut state) = self.cmds.pregen.take() else {
            return;
        };
        let done = {
            let mut host = PregenHost {
                game: self,
                dim: state.dim,
                plan: &mut state.plan,
            };
            state.task.tick(&mut host)
        };
        if !done {
            self.cmds.pregen = Some(state);
        }
    }

    /// Whether the level in place has a running task, which the server pumps
    /// between its ticks (`pump_chunks`).
    pub(in crate::game) fn pregen_runs_here(&self) -> bool {
        self.cmds
            .pregen
            .as_ref()
            .is_some_and(|t| t.dim == self.dim && !t.task.paused())
    }

    /// Whether a task runs with nobody on the server: no player can notice a tick that waits for
    /// a core, so the workers may take every one ([`horizon_threads::jobs::Pool::lend_core`]).
    pub(in crate::game) fn pregenerates_unwatched(&self) -> bool {
        self.cmds.pregen.as_ref().is_some_and(|t| !t.task.paused())
            && self
                .lan
                .as_ref()
                .is_none_or(|host| host.hub.online_or_away_count() == 0)
    }

    /// The level a running task needs ticked, whoever is in it.
    pub(in crate::game) fn pregen_level(&self) -> Option<Dim> {
        self.cmds.pregen.as_ref().map(|t| t.dim)
    }

    /// Keep the workers fed until `until`: collect what they finished and
    /// hand them the next jobs as soon as each one is done, rather than once
    /// a tick.
    pub(in crate::game) fn pump_chunks(&mut self, until: Instant, paused: bool) {
        // Force-loaded chunks too, a mod's held ones as `/forceload`'s: decorating in vanilla's order, a chunk
        // waits for its neighbours far more often than once a tick allows.
        // And the players' chunks while they load, as vanilla's server runs
        // its chunk tasks while it waits for the next tick
        // (`MinecraftServer.waitUntilNextTick`): once a tick, a few jobs per
        // worker (`schedule_generation`) capped joining a world at about 120
        // columns a second with two workers, the workers idle most of the
        // time. Keep the spawn search's requests in every pass, including
        // the next tick's update. Otherwise the first pass consumes them
        // and the second can evict chunks a joining player still needs.
        let areas = self.streaming.extra.len();
        let mut waiting = std::mem::take(&mut self.spawn_wait);
        self.streaming.extra.extend(
            waiting
                .iter()
                .filter(|(dim, _)| *dim == self.dim)
                .map(|(_, chunk)| (*chunk, 0)),
        );
        let players = !paused;
        let viewed = self.viewed_level(self.dim).is_some();
        while self.pregen_runs_here()
            || ((players || viewed || !self.streaming.forced.is_empty()) && self.streaming.busy())
        {
            let now = Instant::now();
            if now >= until {
                break;
            }
            self.streaming
                .wait((until - now).min(Duration::from_millis(5)));
            self.update_world();
        }
        self.streaming.extra.truncate(areas);
        waiting.append(&mut self.spawn_wait);
        self.spawn_wait = waiting;
    }

    /// The console and the player who started the task get the progress.
    fn pregen_report(&mut self, owner: Option<u32>, message: Text) {
        if self.is_dedicated_server() {
            super::super::dedicated::log("INFO", &message.plain());
        } else {
            log::info!("{}", message.plain());
        }
        if let Some(host) = &self.lan {
            if let Some(g) = owner.and_then(|c| host.hub.guest(c)) {
                g.send(&C::SystemChat(play::SystemChat {
                    content: component_nbt(&message.component()),
                    overlay: false,
                }));
            }
        } else if !self.is_dedicated_server() {
            self.system_message(message);
        }
    }
}
