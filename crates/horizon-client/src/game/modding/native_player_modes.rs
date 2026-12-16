//! A player's permission level for native server mods, through a
//! `PlayerRef` (docs/modding/src/how-to/native-mods.md): the `Player` reads the handle's game
//! mode reads don't give, and what the player may do to blocks and other
//! players (`mayUseItemAt`, `canHarmPlayer`). They return None for a stale
//! handle or a player who isn't online here.
use super::Game;
use super::native_entity_refs::block_face_direction;
use super::native_server::PlayerRead;
use horizon_client::items::ItemStack;
use horizon_core::position::BlockPos;
use mod_api::{BlockFace, GameMode, GameProfile, PlayerRef, ProfileProperty};

impl Game<'_> {
    fn permission_for_read(&self, read: &PlayerRead<'_>) -> u8 {
        match read {
            PlayerRead::Guest(g) => g.permission,
            PlayerRead::Acting { .. } if self.lan_acting.is_some() => self.ui.registries.permission,
            PlayerRead::Acting { .. } if self.allow_commands() => 4,
            PlayerRead::Acting { .. } => 0,
        }
    }
    /// `IntegratedServer.getSingleplayerProfile`: the profile the integrated
    /// server launched with (name, UUID, and account properties once fetched).
    /// Available before the owner joins and after they leave; `None` on a
    /// dedicated server or a client.
    pub(super) fn native_singleplayer_profile(&self) -> Option<GameProfile> {
        let config = &self.lan.as_ref()?.hub.lan.shared.config;
        let (name, uuid) = config.singleplayer_profile.as_ref()?;
        let properties = config
            .owner_profile
            .as_deref()
            .map(|owner| {
                owner
                    .properties()
                    .iter()
                    .map(|p| {
                        ProfileProperty::new(p.name.clone(), p.value.clone(), p.signature.clone())
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(GameProfile::new(*uuid, name.clone(), properties))
    }
    /// `MinecraftServer.isSingleplayerOwner`: whether `player` is the integrated
    /// server's owner (their connected name matches the launch profile's name,
    /// ignoring case). `false` on a dedicated server, on a client, or for a
    /// stale or unavailable handle.
    pub(super) fn player_is_singleplayer_owner(&self, player: PlayerRef) -> bool {
        let Some((owner, _)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.lan.shared.config.singleplayer_profile.as_ref())
        else {
            return false;
        };
        let Some(guest) = self.online_player_record(player) else {
            return false;
        };
        guest.name.eq_ignore_ascii_case(owner)
    }
    /// The player's permission level, 0 to 4 (`Player.permissions()`,
    /// `PlayerList.getProfilePermissions`): an op's level, the
    /// single-player owner's 4 with commands allowed. A displaced connected
    /// player keeps their permission level even while their body is unavailable.
    /// None for a stale or unavailable player.
    pub(super) fn player_permission_level(&self, player: PlayerRef) -> Option<u8> {
        let Some(read) = self
            .player_handle_read(player)
            .or_else(|| self.online_player_record(player).map(PlayerRead::Guest))
        else {
            return Some(self.far_of(player)?.permission);
        };
        Some(self.permission_for_read(&read))
    }
    /// The permission level of the player `uuid` before they have a handle: what a connected
    /// player's record holds (a login the server accepted too), else what the server gives them now.
    /// None when no server is open to players.
    pub(super) fn pre_login_permission_level(&self, uuid: u128) -> Option<u8> {
        if !self.is_logical_server() {
            return None;
        }
        Some(self.lan.as_ref()?.hub.permission_of(uuid))
    }
    /// `Player.hasInfiniteMaterials`: the `abilities.instabuild` ability.
    pub(super) fn player_has_infinite_materials(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_handle_read(player)?.instabuild())
    }
    /// `Player.canUseGameMasterBlocks`: `abilities.instabuild` and a
    /// permission level of at least 2, as command blocks, structure blocks
    /// and jigsaws ask.
    pub(super) fn player_can_use_game_master_blocks(&self, player: PlayerRef) -> Option<bool> {
        let read = self.player_handle_read(player)?;
        Some(read.instabuild() && self.permission_for_read(&read) >= 2)
    }
    /// `ServerPlayerGameMode.getPreviousGameModeForPlayer`: the mode the
    /// player last left (`previousPlayerGameType`, saved with the player), or
    /// `Some(None)` when they never changed mode. None for a stale or
    /// unavailable player.
    pub(super) fn player_previous_game_mode(&self, player: PlayerRef) -> Option<Option<GameMode>> {
        Some(match self.player_handle_read(player)? {
            // The acting player's own: a guest's turn swaps theirs in.
            PlayerRead::Acting { .. } => self.previous_mode,
            PlayerRead::Guest(guest) => guest.previous_game_mode.and_then(GameMode::from_id),
        })
    }
    /// `Player.isSecondaryUseActive`: whether the player uses items and
    /// blocks as with sneak held, as vanilla reads it from the shift-key
    /// flag (the same read as `EntityRef::is_shift_key_down`). None for a
    /// stale or unavailable player.
    pub(super) fn player_is_secondary_use_active(&self, player: PlayerRef) -> Option<bool> {
        self.entity_is_shift_key_down(player.entity())
    }
    /// `Player.mayUseItemAt(pos, face, stack)`: the game's own check for an
    /// item used on a block (`Game::may_use_item_at`), with the player's
    /// `mayBuild` as the handle reads it. None for a stale or unavailable
    /// player, and for a guest in another level than the one in place, whose
    /// blocks it can't test.
    pub(super) fn player_may_use_item_at(
        &self,
        player: PlayerRef,
        pos: [i32; 3],
        face: BlockFace,
        stack: &ItemStack,
    ) -> Option<bool> {
        if let PlayerRead::Guest(guest) = self.player_handle_read(player)?
            && guest.dimension != self.dim.id()
        {
            return None;
        }
        let may_build = self.player_may_build(player)?;
        Some(self.may_use_item_at(may_build, pos, block_face_direction(face), stack))
    }
    /// Apply the same level interaction check used for player-owned
    /// projectiles, after resolving the player in the current level.
    pub(super) fn player_may_interact(&self, player: PlayerRef, pos: [i32; 3]) -> Option<bool> {
        let pos = BlockPos::new(pos[0], pos[1], pos[2]);
        match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => Some(self.may_interact_at(pos)),
            PlayerRead::Guest(guest) if guest.dimension == self.dim.id() => {
                Some(self.shooter_may_interact_at(Some(guest.conn), pos))
            }
            PlayerRead::Guest(_) => None,
        }
    }

    /// `ServerPlayer.canHarmPlayer(other)`: the `pvp` rule and the two
    /// players' teams, as an attack, an arrow or a trident asks them
    /// (`player_may_harm`). None when either handle is stale or unavailable.
    pub(super) fn player_can_harm(&self, player: PlayerRef, other: PlayerRef) -> Option<bool> {
        self.player_handle_read(player)?;
        self.player_handle_read(other)?;
        let attacker = self.native_target_team(self.native_entity_target(player.entity())?)?;
        let victim = self.native_target_team(self.native_entity_target(other.entity())?)?;
        Some(self.player_may_harm(victim, attacker))
    }

    /// `BlockState.getCloneItemStack(level, pos, include_data)` for `player`:
    /// the block's own clone item unless a block part's `clone_item_stack`
    /// answers in its place, run with `player` as the acting player. Does not
    /// copy block-entity data, check reach or game mode, or give anything to
    /// the player.
    pub(super) fn player_clone_item_stack(
        &mut self,
        player: PlayerRef,
        level: mod_api::LevelRef,
        pos: [i32; 3],
        include_data: bool,
    ) -> Option<ItemStack> {
        if !self.level_in_place(level) || !self.world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return None;
        }
        let mut stack = None;
        self.native_as_player_handle(player, |game| {
            stack = game.acting_clone_stack(pos, include_data);
        })
        .then_some(stack)
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Game;
    use super::super::api_values::test_snapshot;
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::{chunk::Chunk, items::ItemStack};
    use horizon_core::nbt::Tag;
    use mod_api::__private::game::*;
    use mod_api::BlockFace;
    use std::sync::Arc;

    fn set_mode(game: &mut Game<'_>, uuid: u128, mode: i32) {
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            if g.uuid == uuid {
                g.game_mode = mode;
                g.abilities.update_for_mode(mode);
            }
        });
    }

    /// A stack that, in adventure mode, places on `block` only.
    fn placing_on(block: &str) -> ItemStack {
        let mut stack = ItemStack::new("minecraft:stone", 1);
        stack.data_mut().set_other(
            "minecraft:can_place_on",
            Some(Tag::compound([("blocks", Tag::String(block.into()))])),
        );
        stack
    }

    /// `Player.mayUseItemAt`: builders always may, adventure and spectator
    /// players only where the stack's `can_place_on` matches the block
    /// clicked, which lies opposite the face from the placed position.
    #[test]
    #[ignore = "daily"]
    fn item_use_follows_the_mode_the_stack_and_the_clicked_block() {
        with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(5, 63, 5, stone).unwrap();
            set_mode(game, 13, 2);
            let (builder, adventurer) = (game.player(12).unwrap(), game.player(13).unwrap());
            let plain = test_snapshot(&ItemStack::new("minecraft:stone", 1));
            let on_stone = test_snapshot(&placing_on("minecraft:stone"));
            let on_dirt = test_snapshot(&placing_on("minecraft:dirt"));
            let up = |player: mod_api::PlayerRef, game: &Game<'_>, stack| {
                player.may_use_item_at(game, [5, 64, 5], BlockFace::Up, stack)
            };

            // Survival builds with anything.
            assert_eq!(up(builder, game, &plain), Some(true));
            // Adventure needs the component, naming the block clicked (the stone below).
            assert_eq!(up(adventurer, game, &plain), Some(false));
            assert_eq!(up(adventurer, game, &on_dirt), Some(false));
            assert_eq!(up(adventurer, game, &on_stone), Some(true));
            // The same placed position clicked on a side face lies against air.
            assert_eq!(
                adventurer.may_use_item_at(game, [5, 64, 5], BlockFace::North, &on_stone),
                Some(false)
            );
            // The acting player in their own turn answers alike.
            let acting = game
                .as_guest(13, |game| up(adventurer, game, &on_stone))
                .unwrap();
            assert_eq!(acting, Some(true));
            // A spectator may not build either, so the same rule applies.
            set_mode(game, 13, 3);
            assert_eq!(up(adventurer, game, &plain), Some(false));
            assert_eq!(up(adventurer, game, &on_stone), Some(true));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn interaction_query_applies_spawn_protection_and_the_border() {
        use super::super::execution_role::ExecutionRole;
        with_guests(|game| {
            game.options.execution_role = ExecutionRole::DedicatedServer;
            game.level.world_spawn = Some([0, 64, 0]);
            game.border.set_center([0.0, 0.0]);
            game.border.set_size(64.0);

            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.ops.insert(12, 4);
            hub.spawn_protection = 8;

            let op = game.player(12).unwrap();
            let guest = game.player(13).unwrap();
            for (pos, op_expected, guest_expected) in [
                ([8, 64, 8], true, false),
                ([9, 64, 8], true, true),
                ([40, 64, 0], false, false),
            ] {
                assert_eq!(op.may_interact(&*game, pos), Some(op_expected));
                assert_eq!(guest.may_interact(&*game, pos), Some(guest_expected));
                assert_eq!(
                    game.as_guest(13, |game| guest.may_interact(&*game, pos)),
                    Some(Some(guest_expected))
                );
            }

            let unknown = mod_api::__private::game::player_ref(guest.entity(), 99);
            assert_eq!(unknown.may_interact(&*game, [0, 64, 0]), None);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |guest| guest.dimension = "minecraft:the_nether".into())
                .unwrap();
            assert_eq!(guest.may_interact(&*game, [0, 64, 0]), None);
        });
    }

    /// `ServerPlayer.canHarmPlayer`: the `pvp` rule first, then the teams
    /// (allies hurt each other only with friendly fire on).
    #[test]
    #[ignore = "daily"]
    fn one_player_may_harm_another_by_the_pvp_rule_and_their_teams() {
        use horizon_client::gamerules::Value;
        with_guests(|game| {
            let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
            assert_eq!(a.can_harm(&*game, b), Some(true), "no teams, pvp on");

            let board = &mut game.score.board;
            board.add_team("red").allow_friendly_fire = false;
            board.add_to_team("guest12", "red");
            board.add_to_team("guest13", "red");
            assert_eq!(
                a.can_harm(&*game, b),
                Some(false),
                "allies, no friendly fire"
            );
            assert_eq!(b.can_harm(&*game, a), Some(false));

            game.score.board.add_team("red").allow_friendly_fire = true;
            assert_eq!(
                a.can_harm(&*game, b),
                Some(true),
                "allies with friendly fire"
            );

            game.ui.rules.set("pvp", Value::Bool(false));
            assert_eq!(
                a.can_harm(&*game, b),
                Some(false),
                "pvp off beats the teams"
            );

            // During the attacker's own turn the same answer comes from their state in place.
            let acting = game.as_guest(12, |game| a.can_harm(&*game, b)).unwrap();
            assert_eq!(acting, Some(false));
            game.ui.rules.set("pvp", Value::Bool(true));
            let acting = game.as_guest(12, |game| a.can_harm(&*game, b)).unwrap();
            assert_eq!(acting, Some(true));

            // A handle that names nobody here reads nothing.
            let stale = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(a.fields().entity.epoch(), a.fields().entity.id() + 100),
                a.uuid(),
            );
            assert_eq!(stale.can_harm(&*game, b), None);
            assert_eq!(a.can_harm(&*game, stale), None);
        });
    }

    /// `Player.hasInfiniteMaterials` and `Player.canUseGameMasterBlocks` read
    /// `abilities.instabuild`, not creative game mode: a survival operator
    /// granted `instabuild` passes and a creative operator without `instabuild`
    /// is refused.
    #[test]
    #[ignore = "daily"]
    fn survival_with_instabuild_and_creative_without_instabuild_follow_instabuild() {
        use crate::game::BlockEntity;
        use horizon_protocol::packets::play;

        with_guests(|game| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            // Survival operator with instabuild granted.
            hub.update_guest(12, |g| {
                g.game_mode = 0;
                g.abilities.update_for_mode(0);
                g.abilities.instabuild = true;
                g.permission = 2;
            })
            .unwrap();
            // Creative operator with instabuild revoked.
            hub.update_guest(13, |g| {
                g.game_mode = 1;
                g.abilities.update_for_mode(1);
                g.abilities.instabuild = false;
                g.permission = 4;
            })
            .unwrap();

            let survival_builder = game.player(12).unwrap();
            let creative_restricted = game.player(13).unwrap();

            // Parked reads follow instabuild, not game mode.
            assert_eq!(survival_builder.has_infinite_materials(&*game), Some(true));
            assert_eq!(
                survival_builder.can_use_game_master_blocks(&*game),
                Some(true)
            );
            assert_eq!(
                creative_restricted.has_infinite_materials(&*game),
                Some(false)
            );
            assert_eq!(
                creative_restricted.can_use_game_master_blocks(&*game),
                Some(false)
            );

            // Acting reads and Game::can_use_game_master_blocks follow instabuild too.
            game.as_guest(12, |game| {
                assert!(!game.creative);
                assert!(game.can_use_game_master_blocks());
                assert_eq!(survival_builder.has_infinite_materials(&*game), Some(true));
                assert_eq!(
                    survival_builder.can_use_game_master_blocks(&*game),
                    Some(true)
                );
                // Permission below 2 still denies game-master blocks while keeping infinite materials.
                game.ui.registries.permission = 1;
                assert!(!game.can_use_game_master_blocks());
                assert_eq!(survival_builder.has_infinite_materials(&*game), Some(true));
                assert_eq!(
                    survival_builder.can_use_game_master_blocks(&*game),
                    Some(false)
                );
                game.ui.registries.permission = 2;
            })
            .unwrap();
            game.as_guest(13, |game| {
                assert!(game.creative);
                assert!(!game.can_use_game_master_blocks());
                assert_eq!(
                    creative_restricted.has_infinite_materials(&*game),
                    Some(false)
                );
                assert_eq!(
                    creative_restricted.can_use_game_master_blocks(&*game),
                    Some(false)
                );
            })
            .unwrap();

            // LAN guest game-master packet checks follow instabuild.
            let pos = (0, 64, 0);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let cmd_state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:command_block")
                .unwrap();
            game.world.set(pos.0, pos.1, pos.2, cmd_state).unwrap();
            game.world
                .block_entities
                .insert(pos, BlockEntity::CommandBlock(Box::default()));

            // Creative guest without instabuild is refused.
            game.lan_set_command_block(
                13,
                play::SetCommandBlock {
                    pos: [pos.0, pos.1, pos.2],
                    command: "say blocked".into(),
                    mode: 2,
                    flags: 0,
                },
            );
            let BlockEntity::CommandBlock(cb) = game.world.block_entities.get(&pos).unwrap() else {
                panic!("expected command block");
            };
            assert_eq!(cb.command, "");

            // Survival guest with instabuild is allowed.
            game.lan_set_command_block(
                12,
                play::SetCommandBlock {
                    pos: [pos.0, pos.1, pos.2],
                    command: "say allowed".into(),
                    mode: 2,
                    flags: 0,
                },
            );
            let BlockEntity::CommandBlock(cb) = game.world.block_entities.get(&pos).unwrap() else {
                panic!("expected command block");
            };
            assert_eq!(cb.command, "say allowed");
        });
    }
}
