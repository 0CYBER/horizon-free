//! Commands acting on the other players of a hosted world or a server
//! (EntitySelector.findPlayers and EntityArgument's player targets). The
//! player in place (the host's, or the guest whose turn it is) is
//! `Target::Player`; every other guest is `Target::Guest`, found by name,
//! UUID or selector, and what a command does to them runs with their state
//! swapped in (`for_player`), as their own turn, what it tells them going to
//! their chat.
use super::{Game, Target};
use horizon_client::{command::args::Selector, lan::guest::Guest, text::Text};

impl Target {
    /// A player, in place or not (`instanceof ServerPlayer`).
    pub(in crate::game) fn is_player(self) -> bool {
        matches!(self, Target::Player | Target::Guest(_))
    }
}

/// The target of a command whose target is optional and left out. `CommandSourceStack.getEntityOrException`
/// (`player_only` false: `kill`, `effect clear`, `swing`) takes the source's entity, whatever it is;
/// `getPlayerOrException` (`player_only` true: `gamemode`, `clear`, `spawnpoint`) only a player. `source` is the
/// command's source entity: None when there is no source at all, a command the player in place typed, which acts
/// on that player; Some(None) for a source without an entity (a command block, a function run as the server, the
/// console), which is refused.
pub(in crate::game) fn implied_target(
    source: Option<Option<Target>>,
    player_only: bool,
) -> Result<Target, &'static str> {
    match source {
        None => Ok(Target::Player),
        Some(Some(t)) if !player_only || t.is_player() => Ok(t),
        Some(_) if player_only => Err("permissions.requires.player"),
        Some(_) => Err("permissions.requires.entity"),
    }
}

/// GameType.getName for a guest's game mode id.
fn mode_name(id: i32) -> &'static str {
    match id {
        1 => "creative",
        2 => "adventure",
        3 => "spectator",
        _ => "survival",
    }
}

impl Game<'_> {
    /// The guest `conn`, while the hub is in `self.lan`.
    pub(in crate::game) fn command_guest(&self, conn: u32) -> Option<&Guest> {
        self.lan.as_ref()?.hub.guest(conn)
    }

    /// `PlayerList.getPlayers` but the player in place: the guests who
    /// joined the world.
    pub(in crate::game) fn command_players(&self) -> impl Iterator<Item = &Guest> {
        let acting = self.lan_acting;
        self.lan
            .iter()
            .flat_map(|h| h.hub.online_players())
            .filter(move |g| Some(g.conn) != acting && self.native_command_player_available(g))
    }

    /// Native console calls cannot reach an outer turn's displaced player.
    /// Ordinary command resolution is unchanged, including nested turns.
    fn native_command_player_available(&self, guest: &Guest) -> bool {
        !self.native_command_filter || self.entity(guest.entity_id as u32).is_some()
    }

    /// The entity the command runs as (`CommandSourceStack.getEntity`): a
    /// command typed by the player in place runs as them, the server
    /// console's as nobody.
    pub(in crate::game) fn source_entity(&self) -> Option<Target> {
        match self.command_source {
            Some(s) => s.entity,
            None => self.player.is_some().then_some(Target::Player),
        }
    }

    /// [`implied_target`] for this command's source: the entity a command with no target acts on.
    pub(in crate::game) fn implied(&self, player_only: bool) -> super::R<Target> {
        implied_target(self.command_source.map(|s| s.entity), player_only)
            .map_err(|key| super::err(key, &[]))
    }

    /// `CommandSourceStack.getPlayerOrException` for the commands whose
    /// player argument is optional: the source's player (the player in
    /// place when it has none, as before).
    pub(in crate::game) fn implied_player(&self) -> Target {
        self.source_entity()
            .filter(|t| t.is_player())
            .unwrap_or(Target::Player)
    }

    /// The name of the server's own source: "Rcon" for a command an RCON client sent
    /// (`RconConsoleSource`), "Server" otherwise (`MinecraftServer.createCommandSourceStack`).
    pub(in crate::game) fn server_name(&self) -> Text {
        Text::literal(if self.rcon_source { "Rcon" } else { "Server" })
    }

    /// The `source` command block's own name (`BaseCommandBlock.getName`):
    /// the name captured when its source was created, so a command that
    /// destroys or renames the block before acting (a function whose first
    /// line is `setblock ~ ~ ~ minecraft:air` at its own position) still
    /// names the issuer. A source built without a capture falls back to a
    /// lookup in the level the block issued the command from
    /// (`origin_dimension`): `execute in` puts another level in place
    /// (`with_source`) while keeping the block and its origin, so the block
    /// at those coordinates in the level now in place is not the issuer.
    pub(in crate::game) fn source_block_name(
        &self,
        source: &super::execute::Source,
    ) -> Option<Text> {
        if let Some(id) = source.block_name {
            return super::execute::captured_block_name(id);
        }
        let pos = source.block?;
        let world = if source.origin_dimension == self.dim {
            Some(&self.world)
        } else {
            self.levels.parked_world(source.origin_dimension)
        }?;
        match world.block_entities.get(&pos) {
            Some(horizon_client::containers::BlockEntity::CommandBlock(block)) => {
                Some(block.name())
            }
            _ => None,
        }
    }

    /// `CommandSourceStack.getDisplayName`: the executing entity's name, the
    /// command block's or minecart's own name when the source has no entity,
    /// or the server's.
    pub(in crate::game) fn source_display_name(&mut self) -> Text {
        match self.command_source {
            Some(source) => match source.entity {
                Some(target) => self.where_held(target, |g| g.target_name(target)),
                // A command another region sent is from the player who typed it there.
                None if self.regions.remote_source.is_some() => self
                    .remote_source_name()
                    .unwrap_or_else(|| self.server_name()),
                None => self
                    .source_block_name(&source)
                    .or_else(|| {
                        source.cart.and_then(|id| {
                            self.carts
                                .iter()
                                .find(|cart| cart.id == id)
                                .map(|cart| cart.command.name())
                        })
                    })
                    .unwrap_or_else(|| self.server_name()),
            },
            None => self.player_display_name(),
        }
    }

    /// `PlayerList.getPlayerByName`: names are not case sensitive. Horizon:
    /// on a server where a mod gave players nicknames
    /// (`native_set_nickname`), a name no player has finds the player going
    /// by it, without its `~` or with it (quoted), so `/msg` and `/tell`
    /// reach a player by the name chat shows. No nickname, no change.
    pub(super) fn player_named(&self, name: &str) -> Option<Target> {
        if !self.lan_acting_fake
            && self.player.is_some()
            && name.eq_ignore_ascii_case(self.acting_player_name())
        {
            return Some(Target::Player);
        }
        // `command_players().find(name)`: the players of that name come from the guests' name index, so a
        // lookup no longer compares every player's name.
        let acting = self.lan_acting;
        self.lan
            .iter()
            .flat_map(|h| h.hub.online_players_named(name))
            .find(|g| Some(g.conn) != acting && self.native_command_player_available(g))
            .map(|g| Target::Guest(g.conn))
            .or_else(|| self.player_nicknamed(name))
    }

    /// The player whose nickname is `name` (any case, a leading `~` either
    /// side ignored).
    fn player_nicknamed(&self, name: &str) -> Option<Target> {
        let bare = |s: &str| s.strip_prefix('~').unwrap_or(s).to_ascii_lowercase();
        let wanted = bare(name);
        let hub = &self.lan.as_ref()?.hub;
        let uuid = hub
            .nicknames
            .iter()
            .find(|(_, nick)| bare(nick) == wanted)?
            .0;
        self.target_by_uuid(*uuid)
    }

    /// The player with a UUID, in any level, else the entity of the level in place
    /// (`Level.getEntity(UUID)`).
    pub(in crate::game) fn target_by_uuid(&self, uuid: u128) -> Option<Target> {
        let own = self.lan_acting_uuid.or_else(|| {
            self.level.player_uuid.map(|[a, b, c, d]| {
                (u128::from(a as u32) << 96)
                    | (u128::from(b as u32) << 64)
                    | (u128::from(c as u32) << 32)
                    | u128::from(d as u32)
            })
        });
        if self.player.is_some() && own == Some(uuid) {
            return (!self.lan_acting_fake).then_some(Target::Player);
        }
        if let Some(g) = self.command_players().find(|g| g.uuid == uuid) {
            return Some(Target::Guest(g.conn));
        }
        let words = [96, 64, 32, 0].map(|shift| (uuid >> shift) as u32 as i32);
        self.target_with_uuid(words)
    }

    /// `EntitySelector.findEntities` with a UUID: the first entity with it in the order of
    /// `MinecraftServer.getAllLevels`, whatever level the command runs in.
    pub(in crate::game) fn target_in_loaded_levels(&self, uuid: u128) -> Option<Target> {
        let player = self.target_by_uuid(uuid).filter(|t| t.is_player());
        let level = player.map(|t| self.target_level(t));
        let words = horizon_client::lan::playerdata::uuid_ints(uuid);
        self.loaded_dims()
            .into_iter()
            .find_map(|dim| {
                if level == Some(dim) {
                    player
                } else if dim == self.dim {
                    self.target_with_uuid(words).filter(|t| !t.is_player())
                } else {
                    self.parked_target(dim, words)
                }
            })
            .or(player)
    }

    /// `Level.getEntity(UUID)` of a level not in place, players aside.
    fn parked_target(&self, dim: crate::game::Dim, uuid: [i32; 4]) -> Option<Target> {
        let mut after = None;
        loop {
            let id = self
                .resident_entities
                .table
                .borrow_mut()
                .level_uuid_candidate(dim.key(), uuid, after)?;
            if let Some(target) = self.entity_in_level(dim, id.get()) {
                return Some(target);
            }
            // An entity on its way out can still hold the UUID of the one that replaced it.
            after = Some(id);
        }
    }

    /// The guests a selector looks at, in join order (`PlayerList.getPlayers`),
    /// the one in place as `Target::Player`: all of them, or those in the
    /// source's level when it limits the search to a place
    /// (`isWorldLimited`); `@e` and `@n` skip the dead (`Entity::isAlive`).
    pub(super) fn player_candidates(&self, s: &Selector) -> Vec<Target> {
        let limited = s.distance.is_some()
            || s.pos.iter().any(Option::is_some)
            || s.delta.iter().any(Option::is_some);
        let alive = matches!(s.kind, 'e' | 'n') && s.token.is_none();
        let here = self.dim.id();
        let in_place = self.lan_acting.filter(|_| self.player.is_some());
        self.lan
            .iter()
            .flat_map(|h| h.hub.online_players())
            .filter(|g| self.native_command_player_available(g))
            .filter(|g| !limited || g.dimension == here || Some(g.conn) == in_place)
            // `ServerLevel.getPlayers` no longer holds a dead player whose body
            // was removed (LivingEntity.tickDeath); the player list still does.
            .filter(|g| !limited || g.body_present())
            .filter(|g| !alive || (!g.dead && g.health > 0.0))
            .map(|g| {
                if Some(g.conn) == in_place {
                    Target::Player
                } else {
                    Target::Guest(g.conn)
                }
            })
            .collect()
    }

    /// Whether `t` is a dead player whose body its level no longer holds
    /// (`LivingEntity.tickDeath` removed it at its twentieth tick): still in
    /// the player list until it respawns, but in no level.
    pub(in crate::game) fn player_body_removed(&self, t: Target) -> bool {
        let conn = match t {
            Target::Player => self.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        conn.and_then(|c| self.command_guest(c))
            .is_some_and(|g| !g.body_present())
    }

    /// A guest's experience level and game mode, for `level=` and `gamemode=`.
    pub(super) fn guest_level_and_mode(&self, conn: u32) -> Option<(i32, &'static str)> {
        self.command_guest(conn)
            .map(|g| (g.xp_level, mode_name(g.game_mode)))
    }

    /// `Player.getDisplayName`: the name as its team shows it, suggesting a
    /// `/tell`, showing the player on hover, inserting the name.
    pub(in crate::game) fn player_text(&self, name: &str, uuid: u128) -> Text {
        // A hit names its attacker this way (the death message's killer), so a fight built the same component
        // for the same few thousand players again and again. Without a name-format listener the text is a
        // function of the name, the UUID and the team's look, which the memo compares.
        if !name_memo::usable() {
            return self.player_text_built(name, uuid);
        }
        let team = self.score.board.players_team(name);
        if let Some(kept) = name_memo::kept(name, uuid, team) {
            debug_assert!(
                kept == self.player_text_built(name, uuid)
                    && kept.component() == self.player_text_built(name, uuid).component(),
                "the kept chat name of {name} differs from a built one"
            );
            return kept;
        }
        let built = self.player_text_built(name, uuid);
        name_memo::keep(name, uuid, team, &built);
        built
    }

    /// [`Self::player_text`], built now.
    fn player_text_built(&self, name: &str, uuid: u128) -> Text {
        let shown = match self.score.board.players_team(name) {
            Some(team) => team.formatted_name(Text::literal(name)),
            None => Text::literal(name),
        };
        let mut shown = shown.with_component_fields(vec![
            (
                "click_event".into(),
                serde_json::json!({"action": "suggest_command", "command": format!("/tell {name} ")}),
            ),
            (
                "hover_event".into(),
                serde_json::json!({"action": "show_entity", "id": "minecraft:player",
                    "uuid": horizon_protocol::crypto::uuid_string(uuid), "name": name}),
            ),
            ("insertion".into(), name.into()),
        ]);
        horizon_client::lan::hub::native_player_name_format(
            &self.loop_context,
            &Text::literal(name),
            &mut shown,
        );
        shown
    }

    /// Run `f` for the player `t` (None for anything else): in place, or
    /// with the guest's state swapped in, in their level, as their own turn.
    /// What `f` tells the player (`system_message`) goes to their chat; the
    /// command's own feedback is the caller's to send.
    pub(in crate::game) fn for_player<T>(
        &mut self,
        t: Target,
        f: impl FnOnce(&mut Self) -> T,
    ) -> Option<T> {
        let conn = match t {
            Target::Player => return self.in_acting_player_level(f),
            Target::Guest(conn) if self.lan_acting == Some(conn) => {
                return self.in_acting_player_level(f);
            }
            Target::Guest(conn) => conn,
            _ => return None,
        };
        let dimension = self.lan.as_ref()?.hub.guest(conn)?.dimension;
        self.in_guest_level(dimension, |game, back| {
            game.as_guest_messaged_from(conn, back, f)
        })
    }
}

/// The chat names `Game::player_text` built, one per player UUID, each with what it was
/// built from: the name and the team's colour, prefix and suffix (`Team::formatted_name` reads nothing else). An
/// answer is given back only for the same name, UUID and look, and only while no mod listens to the name-format
/// hook (a listener may answer differently each time, so every ask goes to it). The table is cleared when it holds
/// more players than a big server has.
mod name_memo {
    use horizon_client::{fast_hash::FxHashMap, scoreboard::Team, text::Text};
    use std::cell::RefCell;

    /// The most players kept before the table starts again.
    const KEPT_MAX: usize = 16_384;

    /// What a team adds to a member's name.
    struct Look {
        color: Option<String>,
        prefix: serde_json::Value,
        suffix: serde_json::Value,
    }

    impl Look {
        fn of(team: Option<&Team>) -> Option<Self> {
            team.map(|t| Self {
                color: t.color.clone(),
                prefix: t.prefix.clone(),
                suffix: t.suffix.clone(),
            })
        }
        fn is(this: Option<&Self>, team: Option<&Team>) -> bool {
            match (this, team) {
                (None, None) => true,
                (Some(look), Some(t)) => {
                    look.color == t.color && look.prefix == t.prefix && look.suffix == t.suffix
                }
                _ => false,
            }
        }
    }

    struct Kept {
        name: String,
        look: Option<Look>,
        text: Text,
    }

    thread_local! {
        static KEPT: RefCell<FxHashMap<u128, Kept>> = RefCell::new(FxHashMap::default());
    }

    /// Whether the memo may answer: no mod listens to the name-format hook.
    pub(super) fn usable() -> bool {
        !mod_api::__private::listened(mod_api::HookId::PlayerNameFormat)
    }

    /// The text kept for this name, UUID and team look.
    pub(super) fn kept(name: &str, uuid: u128, team: Option<&Team>) -> Option<Text> {
        KEPT.with_borrow(|kept| {
            let k = kept.get(&uuid)?;
            (k.name == name && Look::is(k.look.as_ref(), team)).then(|| k.text.clone())
        })
    }

    /// Keeps `text` as the chat name of this name, UUID and team look.
    pub(super) fn keep(name: &str, uuid: u128, team: Option<&Team>, text: &Text) {
        KEPT.with_borrow_mut(|kept| {
            if kept.len() >= KEPT_MAX && !kept.contains_key(&uuid) {
                kept.clear();
            }
            kept.insert(
                uuid,
                Kept {
                    name: name.to_owned(),
                    look: Look::of(team),
                    text: text.clone(),
                },
            );
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn text(s: &str) -> Text {
            Text::literal(s)
        }

        /// The memo answers only for the same name, UUID and team look, and a newer text replaces an older one.
        #[test]
        fn the_kept_name_needs_the_same_name_uuid_and_look() {
            let mut board = horizon_client::scoreboard::Scoreboard::default();
            board.add_team("red").color = Some("red".into());
            board.add_team("blue").color = Some("blue".into());
            board.add_team("prefixed").color = Some("red".into());
            board.team_mut("prefixed").unwrap().prefix = serde_json::json!({"text": "[A] "});
            board.add_team("suffixed").color = Some("red".into());
            board.team_mut("suffixed").unwrap().suffix = serde_json::json!({"text": " *"});
            keep("Ann", 1, None, &text("Ann plain"));
            assert_eq!(
                kept("Ann", 1, None).map(|t| t.plain()),
                Some("Ann plain".into())
            );
            assert!(kept("Ann", 2, None).is_none(), "another UUID");
            assert!(kept("Bob", 1, None).is_none(), "another name");
            assert!(kept("Ann", 1, board.team("red")).is_none(), "now in a team");
            keep("Ann", 1, board.team("red"), &text("Ann red"));
            assert_eq!(
                kept("Ann", 1, board.team("red")).map(|t| t.plain()),
                Some("Ann red".into())
            );
            assert!(
                kept("Ann", 1, board.team("blue")).is_none(),
                "the team's colour changed"
            );
            assert!(
                kept("Ann", 1, board.team("prefixed")).is_none(),
                "the team's prefix changed"
            );
            assert!(
                kept("Ann", 1, board.team("suffixed")).is_none(),
                "the team's suffix changed"
            );
            assert!(
                kept("Ann", 1, None).is_none(),
                "left the team: the newer text replaced the plain one"
            );
        }

        /// The table never holds more than its cap.
        #[test]
        fn the_table_starts_again_when_full() {
            for uuid in 0..(KEPT_MAX as u128 + 10) {
                keep("P", uuid, None, &text("P"));
            }
            KEPT.with_borrow(|kept| assert!(kept.len() <= KEPT_MAX));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Target, implied_target};

    /// `getEntityOrException` and `getPlayerOrException` for a command with no target: the source's entity (a
    /// player only, for the player forms); a source without an entity, or a non-player one for a player form, is
    /// refused; no source at all (the player in place typed it) stays that player.
    #[test]
    fn a_command_with_no_target_acts_on_its_source_as_vanilla_does() {
        for player_only in [false, true] {
            assert_eq!(implied_target(None, player_only), Ok(Target::Player));
            for player in [Target::Player, Target::Guest(2)] {
                assert_eq!(implied_target(Some(Some(player)), player_only), Ok(player));
            }
        }
        let pig = Target::Mob(5);
        assert_eq!(implied_target(Some(Some(pig)), false), Ok(pig));
        assert_eq!(
            implied_target(Some(Some(Target::Cart(6))), false),
            Ok(Target::Cart(6))
        );
        assert_eq!(
            implied_target(Some(Some(pig)), true),
            Err("permissions.requires.player")
        );
        assert_eq!(
            implied_target(Some(None), false),
            Err("permissions.requires.entity")
        );
        assert_eq!(
            implied_target(Some(None), true),
            Err("permissions.requires.player")
        );
    }
}

#[cfg(test)]
mod game_tests {
    use super::Target;
    use crate::game::Game;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    /// Runs `command` and returns whether it worked and every message it printed, as JSON text.
    fn run(game: &mut Game<'_>, command: &str) -> (bool, String) {
        game.chat_capture = Some(Vec::new());
        let ok = game.run_command(command);
        let said = game.chat_capture.take().unwrap_or_default();
        let said = said
            .iter()
            .map(|t| t.component().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        (ok, said)
    }

    /// A command with no target acts on its source, as vanilla's `getEntityOrException` and
    /// `getPlayerOrException` do: `execute as <pig> run kill` kills the pig, not the player in place; a source
    /// without an entity (the server's) or a pig for a player form is refused.
    #[test]
    #[ignore = "daily"]
    fn a_command_with_no_target_acts_on_its_source_not_the_player_in_place() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            let server = Some(crate::game::commands::execute::Source {
                silent: false,
                ..game.server_source()
            });
            game.command_source = server;
            assert!(game.run_command("summon pig 4.5 200 4.5 {NoAI:1b}"));
            assert!(game.run_command("execute if entity @e[type=minecraft:pig]"));
            // As the pig, a bare `kill` kills the pig.
            let (ok, said) = run(game, "execute as @e[type=minecraft:pig] run kill");
            assert!(ok && said.contains("entity.minecraft.pig"), "{said}");
            assert!(!game.run_command("execute if entity @e[type=minecraft:pig]"));
            // The server's own source has no entity.
            for (command, key) in [
                ("kill", "permissions.requires.entity"),
                ("gamemode creative", "permissions.requires.player"),
                ("clear", "permissions.requires.player"),
            ] {
                let (ok, said) = run(game, command);
                assert!(!ok && said.contains(key), "{command}: {said}");
            }
            // A pig is no player: the player forms refuse it (set as the source directly, as a failed command run
            // through `execute as` prints nothing here).
            assert!(game.run_command("summon pig 6.5 200 6.5 {NoAI:1b}"));
            let pig = game
                .mobs
                .iter()
                .map(|m| m.id)
                .next()
                .expect("the second pig");
            game.command_source = server.map(|s| crate::game::commands::execute::Source {
                entity: Some(Target::Mob(pig)),
                ..s
            });
            let (ok, said) = run(game, "gamemode creative");
            assert!(
                !ok && said.contains("permissions.requires.player"),
                "{said}"
            );
        });
    }

    /// #20506: `LivingEntity.kill` runs `die` inside the command, so the
    /// death is applied (and its message sent) before `/kill` reports its
    /// feedback, not on the guest's next tick.
    #[test]
    #[ignore = "daily"]
    fn killing_a_guest_applies_its_death_inside_the_command() {
        use crate::game::native_player_death::tests::add_guest;
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            add_guest(game);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.loaded = true);
            let (ok, said) = run(game, "kill guest");
            assert!(ok, "{said}");
            assert!(
                game.lan.as_ref().unwrap().hub.guests[0].dead,
                "the death applied inside the command"
            );
            assert!(
                said.contains("commands.kill.success.single"),
                "the kill feedback: {said}"
            );
        });
    }
}
