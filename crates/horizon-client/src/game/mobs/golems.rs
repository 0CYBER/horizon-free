//! Building golems from blocks (`CarvedPumpkinBlock.trySpawnGolem`): a carved
//! pumpkin or jack o'lantern on two snow blocks makes a snow golem, and on a
//! T of four iron blocks (arms along X or Z, nothing beside the legs) an iron
//! golem. Players placing the pumpkin and dispensers share it.
use super::Game;
use horizon_client::Result;
use horizon_client::block_pattern::{
    COPPER_GOLEM_BASE, COPPER_GOLEM_FULL, IRON_GOLEM_BASE, IRON_GOLEM_FULL, PatternMatch,
    SNOW_GOLEM_BASE, SNOW_GOLEM_FULL,
};

#[cfg(test)]
#[path = "tests/copper_golem_tests.rs"]
mod copper_golem_tests;

#[cfg(test)]
#[path = "tests/golem_head_tag_tests.rs"]
mod golem_head_tag_tests;

/// Block extension tag (`data/horizon/tags/block/golem_heads.json`) whose
/// members also count as carved golem heads alongside vanilla pumpkins.
pub(in crate::game) const GOLEM_HEADS_TAG: &str = "horizon:golem_heads";

/// The UUIDs of the players `SUMMONED_ENTITY` reaches for a mob built with
/// the box `built` (`getEntitiesOfClass(ServerPlayer.class,
/// built.inflate(reach))`): each of the level's `players` that is not a
/// spectator and whose box meets that box. `AABB.intersects` is strict: a box
/// that only touches a face is out.
fn summon_witnesses(
    built: horizon_core::geometry::Aabb,
    reach: f64,
    players: impl IntoIterator<Item = super::natural_spawning::LevelPlayer>,
) -> Vec<u128> {
    let reached = built.inflate(horizon_core::geometry::Vec3::new(reach, reach, reach));
    players
        .into_iter()
        .filter(|p| !p.spectator && p.bounds.intersects(reached))
        .map(|p| p.uuid)
        .collect()
}

impl Game<'_> {
    fn golem_block(&self, p: [i32; 3]) -> &str {
        let state = self.world.block(p[0], p[1], p[2]);
        &self.res.facts().get(state).name
    }
    /// Whether the block at `p` can serve as a golem's carved head
    /// (`CarvedPumpkinBlock.PUMPKINS_PREDICATE`, extended by `#horizon:golem_heads`).
    fn is_golem_head(&self, p: [i32; 3]) -> bool {
        let name = self.golem_block(p);
        matches!(
            name,
            "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern"
        ) || self
            .items()
            .block_tags
            .get(GOLEM_HEADS_TAG)
            .is_some_and(|t| t.contains(name))
    }
    /// The blocks of the golem completed at `head` and its spawn base
    /// (`BlockPattern.find`), snow golems first: the snow column
    /// (`SNOW_GOLEM_FULL`: "^", "#", "#") spawns at its bottom, the iron T
    /// (`IRON_GOLEM_FULL`: "~^~", "###", "~#~") under its head. The blocks
    /// come column by column, top first, as `clearPatternBlocks` visits them.
    /// With `base`, `SNOW_GOLEM_BASE` and `IRON_GOLEM_BASE` take any block
    /// where the head will go, as `canSpawnGolem` checks before it is there.
    fn find_golem(
        &self,
        head: [i32; 3],
        base: bool,
    ) -> Option<(&'static str, Vec<[i32; 3]>, [i32; 3])> {
        let air = |p: [i32; 3]| self.res.facts().is_air(self.world.block(p[0], p[1], p[2]));
        let snow = |c: char, p: [i32; 3]| match c {
            '^' => self.is_golem_head(p),
            _ => self.golem_block(p) == "minecraft:snow_block",
        };
        let iron = |c: char, p: [i32; 3]| match c {
            '^' => self.is_golem_head(p),
            '#' => self.golem_block(p) == "minecraft:iron_block",
            _ => air(p),
        };
        let (snow_pattern, iron_pattern) = if base {
            (SNOW_GOLEM_BASE, IRON_GOLEM_BASE)
        } else {
            (SNOW_GOLEM_FULL, IRON_GOLEM_FULL)
        };
        if let Some(m) = snow_pattern.find(head, snow) {
            return Some(("minecraft:snow_golem", m.front_cells(), m.block(0, 2, 0)));
        }
        let m = iron_pattern.find(head, iron)?;
        Some(("minecraft:iron_golem", m.front_cells(), m.block(1, 2, 0)))
    }
    /// `CarvedPumpkinBlock.canSpawnGolem`: a snow or iron golem base, or the
    /// copper golem base (`#minecraft:copper` in its '#' cell).
    pub(super) fn can_spawn_golem(&self, head: [i32; 3]) -> bool {
        self.find_golem(head, true).is_some() || self.find_copper_golem(head, true).is_some()
    }
    /// `BlockInWorld.hasState(block -> block.is(BlockTags.COPPER))`.
    fn is_copper_block(&self, p: [i32; 3]) -> bool {
        let name = self.golem_block(p);
        self.res
            .items()
            .block_tags
            .get("minecraft:copper")
            .is_some_and(|t| t.contains(name))
    }
    /// The copper golem pattern ("^", "#"): a block of `#minecraft:copper` in
    /// any of the six directions from the head, as `BlockPattern.find` tries
    /// every forwards and up pair.
    fn find_copper_golem(&self, head: [i32; 3], base: bool) -> Option<PatternMatch> {
        let pattern = if base {
            COPPER_GOLEM_BASE
        } else {
            COPPER_GOLEM_FULL
        };
        pattern.find(head, |c, p| match c {
            '^' => self.is_golem_head(p),
            _ => self.is_copper_block(p),
        })
    }
    /// `CarvedPumpkinBlock.trySpawnGolem`, after a pumpkin was placed.
    pub(super) fn check_golem_spawn(&mut self, head: [i32; 3]) -> Result<()> {
        if !self.is_golem_head(head) {
            return Ok(());
        }
        let Some((kind, blocks, base)) = self.find_golem(head, false) else {
            return self.try_spawn_copper_golem(head);
        };
        // CarvedPumpkinBlock.spawnGolemInWorld
        self.clear_pattern_blocks(&blocks)?;
        let at = [
            f64::from(base[0]) + 0.5,
            f64::from(base[1]) + 0.05,
            f64::from(base[2]) + 0.5,
        ];
        let id = self.create_triggered(kind, at, 0.0);
        // CarvedPumpkinBlock.trySpawnGolem: setPlayerCreated(true) on the iron golem.
        if kind == "minecraft:iron_golem"
            && let Some(m) = id.and_then(|id| self.mobs.iter_mut().find(|m| m.id == id))
        {
            m.extra.player_created = true;
        }
        self.trigger_summoned(id, 5.0);
        self.update_pattern_blocks(&blocks)
    }
    /// SUMMONED_ENTITY for each player whose box is within `reach` blocks of
    /// the built mob's box: 5 for golems
    /// (`CarvedPumpkinBlock.spawnGolemInWorld`), 50 for the wither
    /// (`WitherSkullBlock.checkSpawn`). A dispenser builds outside any
    /// player's turn, a player's build reaches the others near too, and a
    /// server has no player of its own: each of the level's players it
    /// reaches hears it in their own turn.
    pub(super) fn trigger_summoned(&mut self, id: Option<u32>, reach: f64) {
        let Some(built) = id
            .and_then(|id| self.mobs.iter().find(|m| m.id == id))
            .cloned()
        else {
            return;
        };
        let near = summon_witnesses(built.bounds(), reach, self.level_players_iter());
        if near.is_empty() {
            return;
        }
        let view = self.mob_entity(&built);
        self.for_each_player(|g| {
            let me = horizon_client::lan::playerdata::ints_uuid(g.acting_uuid());
            if near.contains(&me) {
                g.trigger_entity("minecraft:summoned_entity", "entity", &view);
            }
        });
    }
    /// Whether placing a golem head at `head` completes a golem.
    pub(super) fn completes_golem(&self, head: [i32; 3]) -> bool {
        self.find_golem(head, true).is_some() || self.copper_golem_beside(head)
    }
    /// The copper golem a head placed at `head` would complete: a block of
    /// `#minecraft:copper` in one of the six directions. `BlockPattern.find`
    /// starts its cube at the placed block, so a match with the head as the
    /// pumpkin's cell is the first corner it tries; the copper golem base
    /// pattern is wider than that (it accepts a copper block next to any cell
    /// of the cube) and only `canSpawnGolem` asks that.
    fn copper_golem_beside(&self, head: [i32; 3]) -> bool {
        horizon_core::geometry::Direction::ALL.iter().any(|d| {
            let n = d.normal();
            self.is_copper_block([head[0] + n[0], head[1] + n[1], head[2] + n[2]])
        })
    }
    /// `Level.setBlock` of the golem head `state` at `head`, then
    /// `CarvedPumpkinBlock.onPlace`. When the head completes a golem, onPlace
    /// builds it inside setBlock and the spot is air again by the time
    /// setBlock would update neighbours, so it skips them.
    pub(super) fn set_golem_head(
        &mut self,
        head: [i32; 3],
        state: horizon_world::registry::BlockStateId,
    ) -> Result<()> {
        if self.completes_golem(head) {
            let at = horizon_core::position::BlockPos::new(head[0], head[1], head[2]);
            self.with_level(|b, level, ticks| b.set_block(level, ticks, at, state, 2 | 16));
            self.process_level_events()?;
        } else {
            self.level_set(head, state)?;
        }
        self.check_golem_spawn(head)
    }
    /// `EntityType.create(level, TRIGGERED)` and `snapTo`: a built golem or
    /// wither has no spawn finalization and draws nothing from the level.
    pub(super) fn create_triggered(&mut self, kind: &str, at: [f64; 3], yaw: f32) -> Option<u32> {
        let t = self.res.mob_types().get(kind).cloned()?;
        self.next_entity += 1;
        let mut mob = horizon_client::mobs::Mob::new(
            self.next_entity,
            t,
            horizon_core::geometry::Vec3::new(at[0], at[1], at[2]),
            yaw,
        );
        mob.head_yaw = yaw;
        mob.body_yaw = yaw;
        mob.previous_yaw = yaw;
        mob.previous_body_yaw = yaw;
        mob.previous_head_yaw = yaw;
        let id = mob.id;
        self.mobs.push(mob);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        Some(id)
    }
    /// `CarvedPumpkinBlock.clearPatternBlocks`: every cell of the match
    /// becomes air (flags 2) with its destroy event (2001).
    pub(super) fn clear_pattern_blocks(&mut self, cells: &[[i32; 3]]) -> Result<()> {
        let air = self.world.air;
        for &p in cells {
            let state = self.world.block(p[0], p[1], p[2]);
            let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
            self.with_level(|b, level, ticks| b.set_block(level, ticks, pos, air, 2));
            self.level_events
                .push(horizon_world::level::LevelEvent::LevelEvent {
                    id: 2001,
                    pos,
                    data: state.0 as i32,
                    source: None,
                });
        }
        self.process_level_events()
    }
    /// `CarvedPumpkinBlock.updatePatternBlocks`: neighbours of every cell
    /// hear that air arrived.
    pub(super) fn update_pattern_blocks(&mut self, cells: &[[i32; 3]]) -> Result<()> {
        let air = self.world.air;
        for &p in cells {
            let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
            self.with_level(|b, level, ticks| {
                b.update_neighbors_at(level, ticks, pos, b.block(air))
            });
        }
        self.process_level_events()
    }
    /// The copper golem (`CarvedPumpkinBlock.trySpawnGolem`, after the snow
    /// and iron golems): both blocks clear, the golem appears where the
    /// pumpkin was, the copper block becomes the matching copper chest facing
    /// the pumpkin's way (`replaceCopperBlockWithChest`, flags 2) and the
    /// golem takes the block's weathering (`CopperGolem.spawn`).
    fn try_spawn_copper_golem(&mut self, head: [i32; 3]) -> Result<()> {
        let Some(m) = self.find_copper_golem(head, false) else {
            return Ok(());
        };
        // `replaceCopperBlockWithChest` and `getWeatherStateFromPattern` read
        // `getBlock(0, 1, 0)`, the copper cell; the golem spawns at
        // `getBlock(0, 0, 0)`, the pumpkin of the match.
        let copper_at = m.block(0, 1, 0);
        let pumpkin_at = m.block(0, 0, 0);
        let copper = self.world.block(copper_at[0], copper_at[1], copper_at[2]);
        let pumpkin = self
            .world
            .block(pumpkin_at[0], pumpkin_at[1], pumpkin_at[2]);
        let registry = &self.pack.assets.registry;
        let facing = registry
            .state(pumpkin)
            .and_then(|s| s.properties.get("facing").cloned())
            .unwrap_or_else(|| "north".into());
        // getWeatherStateFromPattern: waxed blocks weather like their unwaxed form.
        let base = self
            .golem_block(copper_at)
            .trim_start_matches("minecraft:")
            .trim_start_matches("waxed_");
        let weather = ["exposed", "weathered", "oxidized"]
            .iter()
            .position(|w| base.starts_with(w))
            .map_or(0, |i| i as u8 + 1);
        let cells = m.front_cells();
        self.clear_pattern_blocks(&cells)?;
        let at = [
            f64::from(pumpkin_at[0]) + 0.5,
            f64::from(pumpkin_at[1]) + 0.05,
            f64::from(pumpkin_at[2]) + 0.5,
        ];
        let id = self.create_triggered("minecraft:copper_golem", at, 0.0);
        self.trigger_summoned(id, 5.0);
        self.update_pattern_blocks(&cells)?;
        let direction = match facing.as_str() {
            "south" => horizon_core::geometry::Direction::South,
            "west" => horizon_core::geometry::Direction::West,
            "east" => horizon_core::geometry::Direction::East,
            _ => horizon_core::geometry::Direction::North,
        };
        let pos = horizon_core::position::BlockPos::new(copper_at[0], copper_at[1], copper_at[2]);
        let chest = self.with_level(|b, level, ticks| {
            b.copper_chest_from_block(level, ticks, copper, direction, pos)
        });
        if let Some(chest) = chest {
            self.with_level(|b, level, ticks| b.set_block(level, ticks, pos, chest, 2));
            if let Some(entity) = horizon_client::containers::BlockEntity::for_block(
                &self.res.facts().get(chest).name,
            ) {
                self.world
                    .block_entities
                    .insert((copper_at[0], copper_at[1], copper_at[2]), entity);
            }
        }
        if let Some(m) = id.and_then(|id| self.mobs.iter_mut().find(|m| m.id == id)) {
            m.extra.variant = weather;
            let p = [m.position.x, m.position.y, m.position.z];
            self.audio
                .play("minecraft:entity.copper_golem.spawn", Some(p), 1.0, 1.0);
        }
        self.process_level_events()
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::block_pattern::{
        BlockPattern, IRON_GOLEM_BASE, IRON_GOLEM_FULL, SNOW_GOLEM_BASE, SNOW_GOLEM_FULL,
    };
    use std::collections::HashMap;

    /// `BlockPattern.find` over `blocks` (anything else is air): the cells of
    /// the match, column by column, top first.
    fn find(
        pattern: BlockPattern,
        head: [i32; 3],
        blocks: &[([i32; 3], char)],
    ) -> Option<Vec<[i32; 3]>> {
        let world: HashMap<_, _> = blocks.iter().copied().collect();
        let at = |p: [i32; 3]| world.get(&p).copied().unwrap_or('~');
        let m = pattern.find(head, |c, p| at(p) == c)?;
        Some(m.front_cells())
    }

    /// `CarvedPumpkinBlock.spawnGolemInWorld` and `WitherSkullBlock.checkSpawn`
    /// trigger SUMMONED_ENTITY for every player whose box meets the built
    /// mob's box grown by 5 (50 for the wither). A server has no player of its
    /// own, so a player it serves standing by a golem a dispenser built must
    /// be reached, or nobody there earns "Hired Help". A spectator is not
    /// (`NO_SPECTATORS`), nor a box that only touches the grown box's face.
    #[test]
    fn a_built_golem_reaches_the_players_a_server_serves() {
        use super::super::natural_spawning::LevelPlayer;
        use super::summon_witnesses;
        use horizon_core::geometry::{Aabb, Vec3};
        // A player's 0.6 wide box from `x` up.
        let served = |uuid: u128, x: f64, spectator: bool| LevelPlayer {
            uuid,
            position: Vec3::new(x + 0.3, 64.0, 0.5),
            bounds: Aabb::new(Vec3::new(x, 64.0, 0.2), Vec3::new(x + 0.6, 65.8, 0.8)),
            alive: true,
            creative: false,
            spectator,
        };
        // The built mob's box runs from -0.5 to 1.5 along x: grown by 5, from
        // -5.5 to 6.5.
        let built = Aabb::new(Vec3::new(-0.5, 64.0, -0.5), Vec3::new(1.5, 66.5, 1.5));
        assert_eq!(
            summon_witnesses(built, 5.0, [served(7, 5.0, false)]),
            vec![7]
        );
        let players = [
            served(1, 5.0, true),
            served(2, 6.5, false),
            served(3, -5.75, false),
            served(4, 40.0, false),
        ];
        assert_eq!(summon_witnesses(built, 5.0, players.clone()), vec![3]);
        // The wither's 50 blocks reach the ones further off too.
        assert_eq!(summon_witnesses(built, 50.0, players), vec![2, 3, 4]);
    }

    #[test]
    fn a_snow_golem_column_counts_upright_lying_and_upside_down() {
        let head = [5, 64, 5];
        for step in [
            [0, -1, 0],
            [1, 0, 0],
            [-1, 0, 0],
            [0, 0, 1],
            [0, 0, -1],
            [0, 1, 0],
        ] {
            let at = |n: i32| [0, 1, 2].map(|i| head[i] + step[i] * n);
            let blocks = [(at(0), '^'), (at(1), '#'), (at(2), '#')];
            assert_eq!(
                find(SNOW_GOLEM_FULL, head, &blocks),
                Some(vec![at(0), at(1), at(2)]),
                "snow blocks going {step:?} from the head"
            );
        }
    }

    #[test]
    fn a_bent_or_short_snow_column_is_no_golem() {
        let head = [0, 0, 0];
        let bent = [(head, '^'), ([0, -1, 0], '#'), ([1, -1, 0], '#')];
        assert_eq!(find(SNOW_GOLEM_FULL, head, &bent), None);
        assert_eq!(
            find(SNOW_GOLEM_FULL, head, &[(head, '^'), ([0, -1, 0], '#')]),
            None
        );
    }

    #[test]
    fn an_iron_golem_t_counts_lying_on_its_back() {
        // Head at the origin, body along +x, arms along z, all at y 0.
        let head = [0, 0, 0];
        let blocks = [
            (head, '^'),
            ([1, 0, -1], '#'),
            ([1, 0, 0], '#'),
            ([1, 0, 1], '#'),
            ([2, 0, 0], '#'),
        ];
        let cells = find(IRON_GOLEM_FULL, head, &blocks).expect("a lying iron golem");
        // Column 1, rows 0 to 2: the head, the body and the legs.
        assert_eq!(&cells[3..6], &[[0, 0, 0], [1, 0, 0], [2, 0, 0]]);
        let mut arms_out = blocks.to_vec();
        arms_out.push(([2, 0, 1], '#'));
        assert_eq!(
            find(IRON_GOLEM_FULL, head, &arms_out),
            None,
            "a block beside the legs"
        );
    }

    #[test]
    fn the_base_patterns_ignore_the_head() {
        // canSpawnGolem checks the base patterns before the head is there: the
        // head's cell (' ' in the pattern) takes any block.
        let snow = [([0, -1, 0], '#'), ([0, -2, 0], '#')];
        assert_eq!(
            find(SNOW_GOLEM_BASE, [0, 0, 0], &snow),
            Some(vec![[0, 0, 0], [0, -1, 0], [0, -2, 0]])
        );
        assert_eq!(find(SNOW_GOLEM_FULL, [0, 0, 0], &snow), None);
        let iron = [
            ([-1, 0, 0], '#'),
            ([0, 0, 0], '#'),
            ([1, 0, 0], '#'),
            ([0, -1, 0], '#'),
        ];
        assert!(find(IRON_GOLEM_BASE, [0, 1, 0], &iron).is_some());
        assert_eq!(find(IRON_GOLEM_FULL, [0, 1, 0], &iron), None);
    }

    #[test]
    fn the_first_corner_of_the_search_cube_wins() {
        // There is no snow at the head, so the corners x fastest, then y, then
        // z decide: the column one step along +x is the one taken.
        let column = |c: [i32; 3]| {
            [
                (c, '^'),
                ([c[0], c[1] - 1, c[2]], '#'),
                ([c[0], c[1] - 2, c[2]], '#'),
            ]
        };
        let blocks: Vec<_> = [column([1, 0, 0]), column([0, 1, 0]), column([0, 0, 1])].concat();
        assert_eq!(
            find(SNOW_GOLEM_FULL, [0, 0, 0], &blocks),
            Some(vec![[1, 0, 0], [1, -1, 0], [1, -2, 0]])
        );
    }

    #[test]
    fn forwards_then_up_in_direction_order_picks_the_column() {
        // One head with a snow block below it and along both z ways. Every
        // `up` is tried for one `forwards` before the next forwards, in
        // Direction order and never along `forwards`: down's first usable up
        // is north, so the +z column is the match, not the column below (up,
        // under forwards north) nor the one along -z (south, later).
        let head = [0, 0, 0];
        let blocks = [
            (head, '^'),
            ([0, -1, 0], '#'),
            ([0, -2, 0], '#'),
            ([0, 0, 1], '#'),
            ([0, 0, 2], '#'),
            ([0, 0, -1], '#'),
            ([0, 0, -2], '#'),
        ];
        assert_eq!(
            find(SNOW_GOLEM_FULL, head, &blocks),
            Some(vec![[0, 0, 0], [0, 0, 1], [0, 0, 2]])
        );
    }
}
