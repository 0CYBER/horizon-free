// Native server command registration, filtering, permission gating, dispatch, and far selectors.

impl Game<'_> {
    /// The player whose action or command a hook hears, as their state is
    /// swapped in (`native_run_mod_command`, `native_right_click_block`,
    /// `native_use_on`, `native_break_block`...): None outside such a
    /// hook.
    pub(super) fn native_acting_player(&self) -> Option<PlayerRef> {
        self.player.as_ref()?;
        self.lan_acting_name.as_ref()?;
        self.lan_acting_permission?;
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(self.native_lifecycle.epoch()?, self.native_acting_entity()),
            self.lan_acting_uuid?,
        ))
    }
    /// Runs `line` (no slash) as the server's console does: permission
    /// level 4, from the overworld's spawn, with no output. A teleport to
    /// another level (`execute in minecraft:the_nether run tp Alex 0 70 0`)
    /// happens at the next tick's start, as the console's. Whether it ran
    /// without failing. During a guest's turn, live players (including the
    /// acting player) are reachable; displaced outer players are excluded
    /// from name, UUID and selector resolution on this path only.
    pub(super) fn native_run_command(&mut self, line: &str) -> bool {
        self.run_console_command(line, false).0
    }
    /// The one path `native_run_command` and `native_run_command_with_output` run a line
    /// by: the console's source from the overworld's spawn, the native command filter on,
    /// and the running command's own chat capture, so a call inside another capture leaves
    /// the outer one as it was. With `capture`, the source is not silent and the feedback
    /// comes back as the second value.
    pub(super) fn run_console_command(
        &mut self,
        line: &str,
        capture: bool,
    ) -> (bool, Vec<horizon_client::text::Text>) {
        if self.lan.is_none() {
            return (false, Vec::new());
        }
        let base = self.server_source();
        let server = execute::Source {
            dimension: Dim::Overworld,
            silent: base.silent && !capture,
            ..base
        };
        let outer = self.command_source.replace(server);
        let outer_remote = self.regions.remote_source.take();
        let filter = std::mem::replace(&mut self.native_command_filter, true);
        let outer_capture = capture.then(|| self.chat_capture.replace(Vec::new()));
        // With regions on, a command whose targets another region holds is sent there (region_scatter.rs) and
        // runs at its next tick: it ran, though it found nothing here. What it tells there is not captured.
        let outer_scatter = self.take_scattered();
        let outer_routed = std::mem::take(&mut self.regions.routed_away);
        let result = self.as_console(|game| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| game.run_command(line)))
        });
        let sent = !self.take_scattered().is_empty() || self.regions.routed_away;
        self.regions.scatter_rx = outer_scatter;
        self.regions.routed_away = outer_routed;
        let result = result.map(|ran| ran || sent);
        let lines = match outer_capture {
            Some(outer_capture) => {
                std::mem::replace(&mut self.chat_capture, outer_capture).unwrap_or_default()
            }
            None => Vec::new(),
        };
        self.native_command_filter = filter;
        self.regions.remote_source = outer_remote;
        self.command_source = outer;
        (
            result.unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            lines,
        )
    }
    /// The open world's folder (`world/`, beside its `level.dat`): a server
    /// mod keeps its data in a folder of its own there, so the world's
    /// backups carry it. None when no world is open.
    ///
    /// Not on wasm: a path in the game's file system, which a wasm mod has none of; a wasm mod
    /// keeps world data in level attachments.
    pub(super) fn world_dir(&self) -> Option<PathBuf> {
        (!self.world_root.as_os_str().is_empty()).then(|| self.world_root.clone())
    }

    /// The `dimensions` of the open world's settings, as `resolve_world_gen_snapshot` read them
    /// when it opened: a mod's own fields included. None on a client.
    pub(super) fn world_gen_dimensions(&self) -> Option<mod_api::Compound> {
        if !self.is_logical_server() {
            return None;
        }
        match self.level.world_gen_settings.as_ref()?.get("dimensions")? {
            horizon_core::nbt::Tag::Compound(dimensions) => Some(dimensions.clone()),
            _ => None,
        }
    }
}

/// Where the game calls the server hook points.
impl Game<'_> {
    /// A mod changed the commands it registers (`native_register_commands`):
    /// at the start of the next server tick every mod is asked again, the
    /// commands players may run are rebuilt, and every player on the server is
    /// sent their tree again, after `native_player_commands_sent`. Nothing
    /// happens where no world is open to players, and nothing for a server
    /// whose mods never call it. API @API:refresh_commands@.
    pub(super) fn native_refresh_commands(&mut self) {
        self.native_commands.refresh = true;
    }

    /// Asks the mods what root commands each player's tree keeps
    /// (`native_player_commands_sent`) and stores the answer in the hub,
    /// which sends the trees without what the mods took out: for `only`, or
    /// for every placed player.
    pub(super) fn native_filter_commands(&mut self, only: Option<u32>) {
        // `player_commands_sent` can call `player_resend_command_tree`, which comes back here:
        // asked again meanwhile, the running pass is the one that answers and sends.
        if std::mem::replace(&mut self.native_commands.filtering, true) {
            log::warn!(
                "Horizon: player_commands_sent resent a command tree while it was asked; the running pass sends it"
            );
            return;
        }
        // A mod's panic unwinds through here: the flag must not stay set for later passes.
        let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.filter_commands_pass(only);
        }));
        self.native_commands.filtering = false;
        if let Err(payload) = passed {
            std::panic::resume_unwind(payload);
        }
        // A resend a listener asked for meanwhile is done now.
        self.run_deferred_tree_resends();
    }

    fn filter_commands_pass(&mut self, only: Option<u32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let players: Vec<(u32, u128, String)> = host
            .hub
            .guests
            .iter()
            .filter(|g| only.map_or(g.placed, |conn| g.conn == conn))
            .map(|g| (g.conn, g.uuid, g.name.clone()))
            .collect();
        for (conn, uuid, name) in players {
            let hidden_paths = self.node_hidden_paths(uuid);
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let names = host.hub.command_names(conn);
            let mut kept = names.clone();
            let placed = host.hub.guest(conn).is_some_and(|g| g.placed);
            if !placed {
                // A joining player has no world yet: nothing can be told them.
                self.native_player_commands_sent(uuid, &name, &mut kept);
            } else if self.lan_acting == Some(conn) {
                self.native_player_commands_sent(uuid, &name, &mut kept);
            } else {
                self.as_guest(conn, |g| {
                    g.native_player_commands_sent(uuid, &name, &mut kept);
                });
            }
            if let Some(host) = self.lan.as_mut() {
                let _ = host.hub.update_guest(conn, |g| {
                    g.hidden_commands = names.into_iter().filter(|n| !kept.contains(n)).collect();
                    g.hidden_command_paths = hidden_paths;
                });
            }
        }
    }

    /// Asks the permission nodes again for the connection `conn` and stores what they refuse, so the
    /// next tree it is sent (a dimension change, a respawn) does not reuse an earlier decision.
    pub(super) fn native_refresh_node_paths(&mut self, conn: u32) {
        let Some(uuid) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.uuid)
        else {
            return;
        };
        // A resend the handler asks for runs once the paths are stored (`publishing`).
        self.publishing(|game| {
            let hidden_paths = game.node_hidden_paths(uuid);
            if let Some(host) = game.lan.as_mut() {
                let _ = host
                    .hub
                    .update_guest(conn, |g| g.hidden_command_paths = hidden_paths);
            }
        });
    }

    /// Whether players' command trees wait for their permission nodes, asked with the player
    /// placed (`send_tree_with_fresh_nodes`, which also decides the node-hidden players they
    /// see): only while a node gates a mod command path or hides a player. Otherwise the hub
    /// sends the tree where vanilla does.
    pub(super) fn defers_command_tree(&self) -> bool {
        self.lan
            .as_ref()
            .is_some_and(|host| !host.hub.node_hidden.is_empty())
            || self
                .native_commands
                .registered
                .as_ref()
                .is_some_and(|registered| !registered.gate.is_empty())
    }

    /// Sends the guest on connection `conn` its command tree with the permission nodes asked
    /// again first, for a tree a join (`Hub::place_new_player_with`), `Hub::change_level_with`
    /// or `Hub::respawn_with` left out while the tree is deferred (`defers_command_tree`):
    /// the nodes see the player placed, in its new level. The guest is looked up again after
    /// the nodes answered, since a handler may change the guest list (a fake player removed).
    /// One publication (`publishing`): a resend a handler asks for while the nodes are asked waits
    /// until this tree is sent.
    pub(super) fn send_tree_with_fresh_nodes(&mut self, conn: u32) {
        self.publishing(|game| {
            if let Some(uuid) = game
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .map(|g| g.uuid)
            {
                game.forget_node_answers(Some(uuid));
            }
            game.native_refresh_node_paths(conn);
            // A newcomer, or a player in a new level, sees the node-hidden players its answers
            // allow.
            game.refresh_node_sight();
            if let Some(host) = game.lan.as_ref()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.send_commands(i);
            }
        });
    }

    /// After `Hub::place_new_player_with` left a join's tree out (`deferred`, as
    /// `defers_command_tree` was): the nodes are asked now that the player is placed and
    /// `host.player` finds it, then the tree is sent. A held arrival is not placed yet: it gets
    /// its tree once `confirm_arrival` places it (`send_held_initial_tree`).
    pub(super) fn send_or_hold_initial_tree(&mut self, conn: u32, deferred: bool) {
        if !deferred {
            return;
        }
        let placed = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .is_some_and(|g| g.placed);
        if placed {
            self.send_tree_with_fresh_nodes(conn);
        } else if !self.native_commands.held_trees.contains(&conn) {
            self.native_commands.held_trees.push(conn);
        }
    }

    /// A held arrival on connection `conn` was placed (`confirm_arrival`): the tree its placement
    /// left out is sent, even when no gate is left by now, since nothing else sends a tree to a
    /// player not yet placed; so is it while the tree is deferred. The nodes are asked while the
    /// player can be found.
    pub(super) fn send_held_initial_tree(&mut self, conn: u32) {
        let held = &mut self.native_commands.held_trees;
        let left_out = held.contains(&conn);
        held.retain(|&other| other != conn);
        if left_out || self.defers_command_tree() {
            self.send_tree_with_fresh_nodes(conn);
        }
    }

    /// The gated command paths a permission node refuses this player (empty before a handler is
    /// selected): their tree leaves them out. The answers the game keeps for the player
    /// are used; a node it has no answer for is asked once (`kept_node_answer`).
    fn node_hidden_paths(&mut self, uuid: u128) -> Vec<Vec<String>> {
        let Some(registered) = self.native_commands.registered.as_ref() else {
            return Vec::new();
        };
        if registered.gate.is_empty() {
            return Vec::new();
        }
        let gate = registered.gate.clone();
        gate.denied_for(&mut permission_gate::KeptGameNodes(self), uuid)
    }

    /// Whether a gated command path refuses the run. A player's node is asked afresh; an error
    /// refuses. A source with no player runs it at the usage's level (`permission_gate::refuses`).
    fn native_gate_refuses(&mut self, path: &[String], origin: &mod_api::CommandSource) -> bool {
        let Some((node, level)) = self
            .native_commands
            .registered
            .as_ref()
            .and_then(|registered| registered.gate.node(path))
            .map(|(node, level)| (node.clone(), level))
        else {
            return false;
        };
        permission_gate::refuses(&mut permission_gate::GameNodes(self), &node, level, origin)
    }

    /// `Hub::resend_commands` with the mods' say on each tree.
    pub(super) fn resend_commands_filtered(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.refresh_permissions();
        // A level changed: every kept node answer may have too.
        self.forget_node_answers(None);
        self.native_filter_commands(None);
        self.refresh_node_sight();
        if let Some(host) = self.lan.as_mut() {
            host.hub.resend_commands();
        }
    }

    /// The dispatcher names of a parsed command (`Context::nodes`) when a permission node gates
    /// them; None for an ungated path, and without naming it while nothing is gated.
    fn native_gated_path<R>(&self, parsed: &[(usize, R)]) -> Option<Vec<String>> {
        let gate = &self.native_commands.registered.as_ref()?.gate;
        if gate.is_empty() {
            return None;
        }
        let path = permission_gate::path_names(&self.ui.dispatcher.0, parsed);
        gate.node(&path).is_some().then_some(path)
    }

    /// The source a gated path's node is asked about: the player behind the command when there
    /// is one (`origin_player`: they typed it, or it runs in a function or an advancement reward
    /// of theirs), else the command's own origin (`native_command_origin`): a function no player
    /// runs, a command block, a minecart or the console, which run at the usage's level. The mod
    /// still hears the command's own origin.
    fn native_gate_subject(
        &mut self,
        permission: u8,
    ) -> super::commands::R<mod_api::CommandSource> {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        if !source.origin_player {
            return self.native_command_origin(permission);
        }
        let player = self
            .native_acting_player()
            .ok_or_else(|| super::commands::err("argument.entity.notfound.player", &[]))?;
        Ok(mod_api::CommandSource::Player {
            player,
            permission: mod_api::PermissionLevel::from_level(i32::from(permission)),
        })
    }

    /// Whether the acting player's `line` is kept from the raw listeners. Where a node refuses the
    /// player a gated path under the line's root (`NativeCommandState::root`), only a line that
    /// runs goes raw: the dispatcher's parse of the whole line is a complete usage whose path the
    /// player is not refused. Any other line goes to the run, which answers it, so a raw listener
    /// never sees words it could take as a refused path. A player refused nothing under the root
    /// keeps the raw route for every line. Each node is asked once per line, so a handler's first
    /// answer decides: a complete usage asks only its own node (none for an ungated one), and only
    /// a line that doesn't run asks every node under the root.
    fn native_line_refused(&mut self, line: &str, permission: u8) -> bool {
        let Some(registered) = self.native_commands.registered.as_ref() else {
            return false;
        };
        let nodes = registered.gate.nodes_under(NativeCommandState::root(line));
        if nodes.is_empty() {
            return false;
        }
        let Some(player) = self.native_acting_player() else {
            return false;
        };
        let origin = mod_api::CommandSource::Player {
            player,
            permission: mod_api::PermissionLevel::from_level(i32::from(permission)),
        };
        let dispatcher = &self.ui.dispatcher.0;
        let parsed = dispatcher.parse(line, &self.ui.registries);
        if let Ok((context, _)) = parsed.executable() {
            let path = permission_gate::path_names(dispatcher, &context.nodes);
            return self.native_gate_refuses(&path, &origin);
        }
        nodes.iter().any(|node| {
            permission_gate::refuses(&mut permission_gate::GameNodes(self), node, 0, &origin)
        })
    }

    /// Resolve the source once at the command boundary, retaining its output origin.
    pub(super) fn native_command_origin(
        &mut self,
        permission: u8,
    ) -> super::commands::R<mod_api::CommandSource> {
        use super::commands::err;
        use mod_api::CommandSource;
        let permission = mod_api::PermissionLevel::from_level(i32::from(permission));
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let origin = if let Some(id) = self.exec.functions.last() {
            CommandSource::Function {
                id: mod_api::Identifier::parse(id).map_err(|_| err("command.failed", &[]))?,
                permission,
            }
        } else if let Some((x, y, z)) = source.block {
            CommandSource::CommandBlock {
                position: [x, y, z],
                level: source.origin_dimension.key(),
                permission,
            }
        } else if let Some(id) = source.cart {
            let entity = self
                .with_source(
                    super::commands::execute::Source {
                        dimension: source.origin_dimension,
                        ..source
                    },
                    |game| game.entity(id),
                )
                .ok_or_else(|| err("argument.entity.notfound.entity", &[]))?;
            CommandSource::CommandBlockMinecart { entity, permission }
        } else if source.origin_player {
            let player = self
                .native_acting_player()
                .ok_or_else(|| err("argument.entity.notfound.player", &[]))?;
            CommandSource::Player { player, permission }
        } else {
            CommandSource::Console { permission }
        };
        Ok(origin)
    }

    /// The shared command-node executor, also reached by functions and `execute`.
    pub(super) fn run_native_command(&mut self, context: Context) -> super::commands::R<i32> {
        use super::commands::err;
        // A refused gated path answers as an unknown command, as its tree leaves it out. It is
        // asked before the arguments resolve, so a refused player never sees an argument error.
        if let Some(path) = self.native_gated_path(&context.nodes) {
            let subject = self.native_gate_subject(self.ui.registries.permission)?;
            if self.native_gate_refuses(&path, &subject) {
                return Err(err("command.unknown.command", &[]));
            }
        }
        let start = context.range.0;
        let raw = self
            .exec
            .native_command_input
            .as_deref()
            .and_then(|input| input.get(start..))
            .map(str::to_owned);
        // Merged roots bypass raw guest dispatch so vanilla siblings stay vanilla.
        // Offer only the parsed mod leaf, after the permission checks above.
        if start == 0
            && let Some(line) = raw.as_deref()
            && self.native_commands.level(line).is_none()
            && self.run_registered_player_command(line, self.ui.registries.permission)
        {
            return Ok(1);
        }
        let command = self.resolve_native_command(context)?;
        let origin = self.native_command_origin(self.ui.registries.permission)?;
        let mut ran = false;
        let outer = std::mem::replace(&mut self.exec.native_command_raw, raw);
        let outer_failure = std::mem::take(&mut self.exec.native_command_failure);
        // A vanilla root a mod took over runs in that mod only.
        let owner = command
            .literals
            .first()
            .and_then(|root| self.native_commands.taken(root));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mod_api::__private::with_run_owner(owner, || {
                self.native_run_mod_command(&origin, &command, &mut ran)
            })
        }));
        self.exec.native_command_raw = outer;
        let failure = std::mem::replace(&mut self.exec.native_command_failure, outer_failure);
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if let Some(message) = failure {
            Err(horizon_client::command::CommandError::new(message))
        } else if ran {
            Ok(1)
        } else {
            Err(err("command.unknown.command", &[]))
        }
    }

    pub(super) fn native_command_player_target(
        &self,
        target: super::commands::Target,
    ) -> Option<PlayerRef> {
        use super::commands::Target;
        match target {
            Target::Player => self.native_acting_player(),
            Target::Guest(conn) => self
                .command_guest(conn)
                .and_then(|guest| self.player(guest.uuid)),
            _ => None,
        }
    }

    pub(super) fn native_command_entity_target(
        &mut self,
        target: super::commands::Target,
    ) -> Option<mod_api::EntityRef> {
        if let Some(player) = self.native_command_player_target(target) {
            return Some(player.entity());
        }
        let id = super::native_entities::target_id(target)?;
        self.in_target_level(target, |game| game.entity(id))
            .flatten()
    }

    /// Online players held by other regions that match `selector` for a native mod command argument.
    /// Supports exact player name (and nickname), UUID, and unbounded `@a` selectors.
    fn resolve_native_far_players(
        &self,
        selector: &horizon_client::command::args::Selector,
        players: bool,
        local_uuids: &[u128],
    ) -> Vec<PlayerRef> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return Vec::new();
        };
        match_far_players_for_selector(&host.hub, epoch, selector, players, local_uuids)
    }

    /// `EntityArgument.getEntity` / `getEntities` / `getPlayer` / `getPlayers`:
    /// convert validated arguments through the shared source-aware selector resolver.
    fn resolve_native_command(
        &mut self,
        context: Context,
    ) -> Result<mod_api::CommandInvocation, horizon_client::command::CommandError> {
        use super::commands::err;
        use mod_api::{CommandArgument, CommandArgumentValue as Value};
        let mut arguments = Vec::with_capacity(context.args.len());
        for argument in context.args {
            let ty = parsed_type(&self.ui.dispatcher.0, &context.nodes, argument.range);
            let value = match argument.value {
                Arg::Str(text) if matches!(ty, Some(ArgType::Nbt)) => nbt_value(&text)?,
                // A `player_name` argument takes a name, never a selector.
                Arg::Entity(_) if matches!(ty, Some(ArgType::GameProfile)) => {
                    return Err(err("argument.entity.notfound.player", &[]));
                }
                Arg::Str(value) => Value::String(value),
                Arg::Int(value) => Value::Integer(value),
                Arg::Long(value) => Value::Long(value),
                Arg::Double(value) => Value::Number(value),
                Arg::Bool(value) => Value::Boolean(value),
                Arg::Entity(selector) => {
                    // The parsed node, not its name, determines cardinality: usages may
                    // repeat an argument name or use different kinds on separate branches.
                    let (single, players) = context
                        .nodes
                        .iter()
                        .find_map(|(node, range)| {
                            if *range != argument.range {
                                return None;
                            }
                            match &self.ui.dispatcher.0.nodes[*node].kind {
                                horizon_client::command::NodeKind::Argument {
                                    ty: ArgType::Entity { single, players },
                                    ..
                                } => Some((*single, *players)),
                                _ => None,
                            }
                        })
                        .expect("parsed entity argument has its dispatcher node");
                    let local_targets: Vec<_> = self
                        .select(&selector)
                        .into_iter()
                        .filter(|t| !players || t.is_player())
                        .collect();
                    if players {
                        let mut selected: Vec<PlayerRef> = local_targets
                            .into_iter()
                            .filter_map(|target| self.native_command_player_target(target))
                            .collect();
                        let local_uuids: Vec<u128> = selected.iter().map(|p| p.uuid()).collect();
                        selected.extend(self.resolve_native_far_players(
                            &selector,
                            true,
                            &local_uuids,
                        ));
                        if selected.is_empty() {
                            return Err(err("argument.entity.notfound.player", &[]));
                        }
                        if single && selected.len() > 1 {
                            return Err(err("argument.player.toomany", &[]));
                        }
                        if single {
                            Value::Player(selected[0])
                        } else {
                            Value::Players(selected)
                        }
                    } else {
                        let mut selected: Vec<mod_api::EntityRef> = local_targets
                            .into_iter()
                            .filter_map(|target| self.native_command_entity_target(target))
                            .collect();
                        if selected.is_empty() {
                            selected.extend(
                                self.resolve_native_far_players(&selector, false, &[])
                                    .into_iter()
                                    .map(|p| p.entity()),
                            );
                        }
                        if selected.is_empty() {
                            return Err(err("argument.entity.notfound.entity", &[]));
                        }
                        if single && selected.len() > 1 {
                            return Err(err("argument.entity.toomany", &[]));
                        }
                        if single {
                            Value::Entity(selected[0])
                        } else {
                            Value::Entities(selected)
                        }
                    }
                }
                Arg::Coords(coordinates) => positional_value(
                    ty.as_ref(),
                    &coordinates,
                    self.resolve_coords(&coordinates),
                    self.source_rotation(),
                ),
                Arg::Item(input) => Value::Item(
                    self.command_item_stack(&input, 1)?
                        .try_into_api()
                        .expect("command item validation resolves registered items"),
                ),
                Arg::Resource(id) if matches!(ty, Some(ArgType::Dimension)) => {
                    dimension_value(&id, |dimension| self.level(dimension))?
                }
                Arg::Resource(id) if matches!(ty, Some(ArgType::ResOrTagKey(_))) => {
                    resource_or_tag_value(&id)?
                }
                Arg::Resource(id) => Value::Id(
                    mod_api::Identifier::parse(&id).map_err(|_| err("command.failed", &[]))?,
                ),
                Arg::Custom { kind, value } => custom_value(&kind, value),
                _ => unreachable!("the native tree contains only registered native argument kinds"),
            };
            arguments.push(CommandArgument::new(argument.name, value));
        }
        Ok(self.native_invocation(context.literals, arguments))
    }

    /// `ServerHost::mod_command_raw`: the leaf text of the mod command whose
    /// `run_mod_command` listeners are running, None outside them.
    pub(super) fn mod_command_raw(&self) -> Option<String> {
        mod_api::content::crash::current_native_call()
            .filter(|call| call.hook == "run_mod_command")?;
        self.exec.native_command_raw.clone()
    }

    /// `ServerHost::mod_command_fail`: record the failure `run_native_command`
    /// reports for the running mod command. The first failure for a command
    /// wins; false outside a `run_mod_command` listener, or when one is
    /// already recorded.
    pub(super) fn mod_command_fail(&mut self, message: Text) -> bool {
        if mod_api::content::crash::current_native_call()
            .filter(|call| call.hook == "run_mod_command")
            .is_none()
        {
            return false;
        }
        if self.exec.native_command_failure.is_some() {
            return false;
        }
        self.exec.native_command_failure = Some(message);
        true
    }

    /// Dispatch raw input before parsing a registered player command.
    fn run_registered_player_command(&mut self, line: &str, permission: u8) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::RegisteredPlayerCommand) {
            return false;
        }
        let Some(player) = self.native_acting_player() else {
            return false;
        };
        let mut handled = false;
        self.native_registered_player_command(player, permission, line, &mut handled);
        handled
    }

    /// A guest's command for the mods, inside their swap
    /// (`run_guest_command`): true when one ran it.
    pub(super) fn perform_native_command(&mut self, conn: u32, permission: u8, line: &str) -> bool {
        let Some(host) = &self.lan else {
            return false;
        };
        let root = line.split_whitespace().next();
        if (host.hub.provenance_on() && root == Some("antidupe"))
            || (host.hub.anticheat_command_level().is_some() && root == Some("anticheat"))
        {
            return false;
        }
        if self
            .native_commands
            .level(line)
            .is_none_or(|level| level > permission)
        {
            return false;
        }
        if host.hub.guest(conn).is_none() {
            return false;
        }
        let secret = self.native_commands.secret(line);
        let previous = std::mem::replace(&mut self.ui.registries.permission, permission);
        // A gated path the node refuses goes to the run, which answers it as an unknown command.
        let mut ran = true;
        if self.native_line_refused(line, permission)
            || !self.run_registered_player_command(line, permission)
        {
            ran = self.run_command(line);
        }
        self.ui.registries.permission = previous;
        // The control path captures the feedback: a failed secret line must not echo its text.
        if !ran
            && secret
            && let Some(captured) = self.chat_capture.as_mut()
        {
            captured.clear();
            captured.push(Text::literal(SECRET_INPUT_FAILED));
        }
        true
    }
}

/// What the console logs for a failed line of a secret root, in place of the parser's text.
pub(in crate::game) const SECRET_INPUT_FAILED: &str =
    "The command failed; its text is not logged (secret input)";

impl Game<'_> {
    /// A console line for the mods: true when a mod registered its command
    /// (`native_register_commands`). The console is level 4, so a registered
    /// usage is always allowed; a command no mod takes answers as vanilla's
    /// unknown command.
    pub(super) fn perform_native_console_command(&mut self, line: &str) -> bool {
        if self.lan.is_none()
            || self.native_commands.level(line).is_none()
            || (self.provenance_on() && line.split_whitespace().next() == Some("antidupe"))
            || (self
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.anticheat_command_level().is_some())
                && line.split_whitespace().next() == Some("anticheat"))
        {
            return false;
        }
        let secret = self.native_commands.secret(line);
        self.as_console_in_overworld(|game| {
            let previous = game
                .command_source
                .replace(super::commands::execute::Source {
                    silent: false,
                    ..game.server_source()
                });
            let ran = game.run_command(line);
            game.command_source = previous;
            // A failed line of a secret root (`Command::secret_input`) is answered with the
            // parser's context, which holds what was typed: the caller logs this text instead.
            if !ran
                && secret
                && let Some(captured) = game.chat_capture.as_mut()
            {
                captured.clear();
                captured.push(Text::literal(SECRET_INPUT_FAILED));
            }
        });
        true
    }
}

/// Matches online players held by other regions against `selector` for a native mod command.
fn match_far_players_for_selector(
    hub: &horizon_client::lan::hub::Hub,
    epoch: mod_api::WorldEpoch,
    selector: &horizon_client::command::args::Selector,
    players: bool,
    local_uuids: &[u128],
) -> Vec<PlayerRef> {
    let to_ref = |uuid: u128, entity_id: u32| {
        mod_api::__private::game::player_ref(mod_api::EntityRef::new(epoch, entity_id), uuid)
    };
    if let Some(name) = &selector.player_name {
        if !local_uuids.is_empty() {
            return Vec::new();
        }
        let others = hub.roster_others_list();
        if let Some(entry) = others.iter().find(|e| {
            e.name.eq_ignore_ascii_case(name)
                || e.info
                    .name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        }) {
            return vec![to_ref(entry.uuid, entry.entity_id)];
        }
        let bare = |s: &str| s.strip_prefix('~').unwrap_or(s).to_ascii_lowercase();
        let wanted = bare(name);
        if let Some(far) = hub.nicknames.iter().find_map(|(&uuid, nick)| {
            if bare(nick) == wanted {
                hub.far_player(uuid)
            } else {
                None
            }
        }) {
            return vec![to_ref(far.uuid, far.entity_id)];
        }
        return Vec::new();
    }
    if let Some(uuid) = selector.uuid {
        if !local_uuids.is_empty() {
            return Vec::new();
        }
        return hub
            .far_player(uuid)
            .map(|far| vec![to_ref(far.uuid, far.entity_id)])
            .unwrap_or_default();
    }
    if !players
        || selector.kind != 'a'
        || selector.sort != horizon_client::command::args::Sort::Arbitrary
        || selector.world_limited()
        || selector.token.is_some()
        || selector
            .types
            .iter()
            .any(|(ty, neg)| *neg || ty != "minecraft:player")
        || !selector.tags.is_empty()
        || selector.level.is_some()
        || selector.x_rotation.is_some()
        || selector.y_rotation.is_some()
        || !selector.scores.is_empty()
        || !selector.teams.is_empty()
        || !selector.nbt.is_empty()
        || !selector.advancements.is_empty()
        || !selector.predicates.is_empty()
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for e in hub.roster_others_list() {
        if local_uuids.contains(&e.uuid) {
            continue;
        }
        if !selector
            .names
            .iter()
            .all(|(want, negate)| (e.name == *want) != *negate)
        {
            continue;
        }
        if !selector.gamemodes.is_empty() {
            let Some(mode) = e.place.as_ref().map(|p| match p.game_mode {
                1 => "creative",
                2 => "adventure",
                3 => "spectator",
                _ => "survival",
            }) else {
                continue;
            };
            if !selector
                .gamemodes
                .iter()
                .all(|(want, negate)| (mode == want) != *negate)
            {
                continue;
            }
        }
        if selector.limit > 0 && local_uuids.len() + out.len() >= selector.limit {
            break;
        }
        out.push(to_ref(e.uuid, e.entity_id));
    }
    out
}
