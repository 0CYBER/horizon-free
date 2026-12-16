//! `CommonPlayerSpawnInfo` for a guest: the login, respawn and travel packets share it.

use super::Hub;
use horizon_protocol::packets::play;

impl Hub {
    /// The levels open on the server, in MinecraftServer.levelKeys order: the Login packet's
    /// `levels`. A runtime level is among them while it is open.
    pub fn level_keys(&self) -> Vec<String> {
        ["overworld", "the_end", "the_nether"]
            .map(|l| format!("minecraft:{l}"))
            .into_iter()
            .chain(
                self.config
                    .levels
                    .extra
                    .iter()
                    .map(|level| level.id.to_owned()),
            )
            .collect()
    }

    /// `CommonPlayerSpawnInfo`, with the player's `portalCooldown`, for the level the hub names now.
    pub(in crate::lan) fn spawn_info(
        &self,
        i: usize,
        portal_cooldown: i32,
        sea_level: i32,
    ) -> play::SpawnInfo {
        let level = self.config.dimension.clone();
        self.spawn_info_in(i, &level, portal_cooldown, sea_level)
    }

    /// [`Self::spawn_info`] for the level `level`, which may not be the one the hub names now: the hub
    /// follows the level being ticked, while a guest stays in their own (`Guest::dimension`). A Respawn
    /// that names the wrong level makes the client build that level's shape (the Overworld's 24 sections)
    /// for the guest's chunks (the Nether's 16), and it reads past the end of the first chunk packet
    /// ("Network Protocol Error", `LevelChunkSection.read`).
    pub(in crate::lan) fn spawn_info_in(
        &self,
        i: usize,
        level: &str,
        portal_cooldown: i32,
        sea_level: i32,
    ) -> play::SpawnInfo {
        let g = &self.guests[i];
        let dimension_type = if level == self.config.dimension {
            self.dimension_type
        } else {
            self.sync
                .id(
                    "minecraft:dimension_type",
                    self.config.levels.dimension_type(level),
                )
                .unwrap_or(0)
        };
        play::SpawnInfo {
            dimension_type,
            dimension: level.to_owned(),
            seed: horizon_core::biome::obfuscate_seed(
                self.config
                    .level_seeds
                    .get(level)
                    .copied()
                    .unwrap_or(self.config.seed),
            ),
            game_type: g.game_mode,
            // ServerPlayer.createCommonSpawnInfo:
            // `Optional.ofNullable(gameMode.getPreviousGameModeForPlayer())`.
            previous_game_type: g.previous_game_mode,
            debug: self.debug_world,
            flat: self.flat_world,
            // Player.getLastDeathLocation.
            last_death: g
                .last_death
                .as_ref()
                .map(|(dimension, pos)| play::GlobalPos {
                    dimension: dimension.clone(),
                    pos: *pos,
                }),
            portal_cooldown,
            sea_level,
        }
    }
}
