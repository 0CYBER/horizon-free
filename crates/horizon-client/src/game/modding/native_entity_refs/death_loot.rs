//! `EntityRef::roll_death_loot`: preview a living entity's death loot table (or a named table)
//! with the same `LootContextParamSets.ENTITY` context a real death builds, without hurting the
//! entity or spawning drops or experience. Seeding isolates table draws, not listener effects.

use super::super::{Game, commands::Target, creatures::from_loot, native_server::PlayerRead};
use horizon_client::mobs::drops;
use horizon_items::items::ItemStack;
use horizon_world::loot::{EntityLootParams, LootDamage, LootEntity};
use mod_api::{DeathLootRefusal, EntityRef, LivingRef, PlayerRef};

impl Game<'_> {
    /// Rolls a living entity's death loot table (or an explicit `table`) and returns the
    /// generated stacks. Listeners can still have side effects.
    pub(in crate::game) fn entity_roll_death_loot(
        &mut self,
        entity: EntityRef,
        damage_type: &str,
        direct: Option<EntityRef>,
        causing: Option<EntityRef>,
        player: Option<PlayerRef>,
        table: Option<&str>,
        seed: Option<i64>,
    ) -> Result<Vec<ItemStack>, DeathLootRefusal> {
        if !self.is_logical_server() {
            return Err(DeathLootRefusal::Client);
        }
        let target = self
            .native_entity_target(entity)
            .ok_or(DeathLootRefusal::StaleEntity)?;
        if !matches!(
            target,
            Target::Mob(_)
                | Target::Player
                | Target::Guest(_)
                | Target::Stand(_)
                | Target::Dragon(_)
        ) {
            return Err(DeathLootRefusal::NotLiving);
        }
        if self.health_resources.damage.id(damage_type).is_none() {
            return Err(DeathLootRefusal::UnknownDamageType);
        }
        let direct_target = match direct {
            Some(e) => Some(
                self.native_entity_target(e)
                    .ok_or(DeathLootRefusal::StaleDirect)?,
            ),
            None => None,
        };
        let causing_target = match causing {
            Some(e) => Some(
                self.native_entity_target(e)
                    .ok_or(DeathLootRefusal::StaleCausing)?,
            ),
            None => None,
        };
        // Outer Some means credited; inner None selects the acting player.
        let player_guest = match player {
            Some(p) => {
                let read = self
                    .player_handle_read(p)
                    .ok_or(DeathLootRefusal::StalePlayer)?;
                Some(match read {
                    PlayerRead::Acting { .. } => None,
                    PlayerRead::Guest(g) => Some(g.conn),
                })
            }
            None => None,
        };

        let Some(loot) = self.server_loot.get() else {
            return if table.is_some() {
                Err(DeathLootRefusal::UnknownTable)
            } else {
                Ok(Vec::new())
            };
        };

        let mob_drops = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS);
        let (table_id, saved_seed, raider) = match table {
            Some(explicit) => {
                if !loot.has_table(explicit) {
                    return Err(DeathLootRefusal::UnknownTable);
                }
                let saved_seed = match target {
                    Target::Mob(id) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .map_or(0, |m| m.extra.death_table_seed),
                    _ => 0,
                };
                (explicit.to_owned(), saved_seed, false)
            }
            None => match target {
                Target::Mob(id) => {
                    let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
                        return Err(DeathLootRefusal::StaleEntity);
                    };
                    let Some(id) = drops::death_loot_table(m, mob_drops) else {
                        return Ok(Vec::new());
                    };
                    (
                        id,
                        m.extra.death_table_seed,
                        horizon_client::mobs::raider::is_raider(m.species()),
                    )
                }
                Target::Dragon(_) | Target::Player | Target::Guest(_) | Target::Stand(_) => {
                    // Default entities/<type> tables, including pack-provided ones.
                    if !mob_drops {
                        return Ok(Vec::new());
                    }
                    let id = match target {
                        Target::Stand(id) => {
                            if self.armor_stands.iter().any(|s| s.id == id && s.small) {
                                return Ok(Vec::new());
                            }
                            "minecraft:entities/armor_stand"
                        }
                        Target::Dragon(_) => "minecraft:entities/ender_dragon",
                        _ => "minecraft:entities/player",
                    };
                    if !loot.has_table(id) {
                        return Ok(Vec::new());
                    }
                    (id.to_owned(), 0, false)
                }
                _ => return Err(DeathLootRefusal::NotLiving),
            },
        };

        let this = self
            .death_loot_entity(target)
            .ok_or(DeathLootRefusal::StaleEntity)?;
        let causing_entity = causing_target.and_then(|t| self.death_loot_entity(t));
        let direct_entity = direct_target.and_then(|t| self.death_loot_entity(t));

        let (credited_player, credited_luck) = match player_guest {
            Some(guest) => {
                let entity = self.killer_loot_entity(guest);
                let luck = self.player_luck_for(guest);
                (Some(entity), luck)
            }
            None => (None, 0.0),
        };

        let origin = this.position.unwrap_or([0.0; 3]);
        let params = EntityLootParams {
            this,
            damage: Some(LootDamage {
                kind: damage_type.to_owned(),
                source: causing_entity,
                direct: direct_entity,
                is_direct: Some(causing == direct),
            }),
            player: credited_player,
            luck: credited_luck,
            origin: Some(origin),
        };

        let effective_seed = seed.filter(|&s| s != 0).unwrap_or(saved_seed);
        let world_seed = self.level.seed;
        let place = self.loot_place_at(origin, None);

        let causing_id = causing_target
            .and_then(|t| self.network_entity_id(t))
            .unwrap_or(0);
        let direct_id = direct_target
            .and_then(|t| self.network_entity_id(t))
            .unwrap_or(0);
        let source_pos = direct_target
            .or(causing_target)
            .and_then(|t| self.target_position(t));
        let hurt = mod_api::entity::health::HurtSource {
            damage_type,
            causing: causing_id,
            direct: direct_id,
            position: source_pos,
        };
        let enchanted_loot = mod_api::__private::listened(mod_api::HookId::EnchantedEntityLoot)
            .then(|| LivingRef::new(entity));

        let rolled = horizon_world::loot::with_native_loot_place(place, || match enchanted_loot {
            Some(living) => {
                let mut rolls = crate::game::loot_rolls::ListenedRolls::new(self, living, &hurt);
                drops::roll_entity_table(
                    &loot,
                    world_seed,
                    &table_id,
                    &params,
                    &mut rolls,
                    effective_seed,
                )
            }
            None => {
                let mut rolls = drops::PlainRolls {
                    sequences: &mut self.rand_sequences,
                    level_random: &mut self.world.random,
                };
                drops::roll_entity_table(
                    &loot,
                    world_seed,
                    &table_id,
                    &params,
                    &mut rolls,
                    effective_seed,
                )
            }
        });

        let stacks = rolled
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(|stack| {
                if raider && stack.item == horizon_client::mobs::raider::BANNER {
                    horizon_client::mobs::raider::ominous_banner()
                } else {
                    from_loot(stack)
                }
            })
            .collect();
        Ok(stacks)
    }

    fn player_luck_for(&mut self, guest: Option<u32>) -> f32 {
        let read_own = |g: &mut Self| {
            g.player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:luck").ok())
                .unwrap_or(0.0) as f32
        };
        if let Some(conn) = guest {
            return self.as_guest_here(conn, read_own).unwrap_or(0.0);
        }
        read_own(self)
    }

    fn death_loot_entity(&mut self, target: Target) -> Option<LootEntity> {
        match target {
            Target::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| self.mob_loot_entity(m)),
            Target::Player => Some(self.killer_loot_entity(None)),
            Target::Guest(conn) => Some(self.killer_loot_entity(Some(conn))),
            Target::Stand(id) => {
                let stand = self.armor_stands.iter().find(|s| s.id == id)?;
                let mut e = LootEntity::new("minecraft:armor_stand");
                e.on_fire = stand.fire_ticks > 0;
                e.position = Some([stand.position.x, stand.position.y, stand.position.z]);
                Some(e)
            }
            Target::Dragon(_) => {
                let dragon = self.dragon.as_ref()?;
                let mut e = LootEntity::new("minecraft:ender_dragon");
                e.position = Some([dragon.position.x, dragon.position.y, dragon.position.z]);
                Some(e)
            }
            other => {
                let kind = self.non_living_loot_kind(other)?;
                Some(LootEntity {
                    kind,
                    living: false,
                    position: self.target_position(other),
                    ..LootEntity::default()
                })
            }
        }
    }

    fn non_living_loot_kind(&self, target: Target) -> Option<String> {
        Some(match target {
            Target::General(id) => {
                let row = self
                    .resident_entities
                    .general
                    .rows
                    .iter()
                    .find(|row| row.id == id)?;
                crate::game::general::general_type_catalog()
                    .key(row.type_slot)
                    .to_owned()
            }
            Target::Item(_) => "minecraft:item".into(),
            Target::Orb(_) => "minecraft:experience_orb".into(),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)?
                .entity_type()
                .into(),
            Target::Trident(_) => "minecraft:trident".into(),
            Target::Rocket(_) => "minecraft:firework_rocket".into(),
            Target::Frame(id) => {
                if self.item_frames.iter().any(|f| f.id == id && f.glow) {
                    "minecraft:glow_item_frame".into()
                } else {
                    "minecraft:item_frame".into()
                }
            }
            Target::Painting(_) => "minecraft:painting".into(),
            Target::Boat(id) => {
                let boat = self.boats.iter().find(|b| b.id == id)?;
                let chest = if boat.chest { "chest_" } else { "" };
                let suffix = if &*boat.wood == "bamboo" {
                    "raft"
                } else {
                    "boat"
                };
                format!("minecraft:{}_{chest}{suffix}", boat.wood)
            }
            Target::Cart(id) => self.carts.iter().find(|c| c.id == id)?.kind.id().into(),
            Target::Other(id) => self.others.iter().find(|o| o.id == id)?.kind.clone(),
            Target::Crystal(_) => "minecraft:end_crystal".into(),
            Target::DragonPart(_) => "minecraft:ender_dragon".into(),
            Target::Tnt(_) => "minecraft:tnt".into(),
            Target::Falling(_) => "minecraft:falling_block".into(),
            Target::Cloud(_) => "minecraft:area_effect_cloud".into(),
            Target::Spawner(_) => "minecraft:ominous_item_spawner".into(),
            Target::Knot(_) => "minecraft:leash_knot".into(),
            Target::Hook(_) => "minecraft:fishing_bobber".into(),
            Target::Fangs(_) => "minecraft:evoker_fangs".into(),
            Target::Cushion(_) => "minecraft:cushion".into(),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::with_client_game;
    use crate::game::{
        Audio, Game, Options, Progress, Settings, execution_role, functions, load_resources,
    };
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use horizon_core::{geometry::Vec3, position::ChunkPos, random::RandomSource as _};
    use mod_api::{Authority, DeathLootRefusal, EntityRef, PlayerRef, WorldEpoch};
    use std::sync::Arc;

    const CONTEXT_TABLE: &str = r#"{
        "type": "minecraft:entity",
        "pools": [
            {
                "rolls": 1,
                "condition": [{ "type": "minecraft:killed_by_player" }],
                "entries": [{ "type": "minecraft:item", "name": "minecraft:emerald" }]
            },
            {
                "rolls": 1,
                "bonus_rolls": 2.0,
                "entries": [{ "type": "minecraft:item", "name": "minecraft:gold_nugget" }]
            },
            {
                "rolls": 1,
                "condition": [{
                    "type": "minecraft:damage_source_properties",
                    "predicate": { "is_direct": true }
                }],
                "entries": [{ "type": "minecraft:item", "name": "minecraft:diamond" }]
            },
            {
                "rolls": 1,
                "condition": [{
                    "type": "minecraft:entity_properties",
                    "entity": "this",
                    "predicate": { "minecraft:vehicle": { "minecraft:entity_type": "minecraft:pig" } }
                }],
                "entries": [{ "type": "minecraft:item", "name": "minecraft:saddle" }]
            }
        ]
    }"#;

    const SAVED_TABLE: &str = r#"{
        "type": "minecraft:entity",
        "pools": [{
            "rolls": 1,
            "entries": [{
                "type": "minecraft:item",
                "name": "minecraft:cookie",
                "modifier": [{
                    "type": "minecraft:set_count",
                    "count": { "type": "minecraft:uniform", "min": 1, "max": 5 }
                }]
            }]
        }]
    }"#;

    fn test_game<'a>(
        resources: &'a mut Option<Arc<crate::game::Resources>>,
        dir: &std::path::Path,
    ) -> Game<'a> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = execution_role::ExecutionRole::IntegratedServer;
        let res = resources.insert(loaded.resources);
        let mut game = Game::new(
            res,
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
        game.native_lifecycle
            .begin_open(Authority::IntegratedServer);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 100.0, 8.5)).unwrap());
        super::super::tests::bind_local_player(&mut game, 9000, 99);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("gamemode survival"));

        let tables = dir.join("datapacks/death_preview/data/test/loot_table");
        std::fs::create_dir_all(&tables).unwrap();
        std::fs::write(
            dir.join("datapacks/death_preview/pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(tables.join("context.json"), CONTEXT_TABLE).unwrap();
        std::fs::write(tables.join("saved.json"), SAVED_TABLE).unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/death_preview"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir.to_owned();
        let stack = functions::pack_stack(
            &game.world_root,
            &root,
            &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
            &Default::default(),
            false,
            &[],
            &[],
        );
        game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
        game.sync_loot_table_ids();
        game.load_server_loot();
        game
    }

    fn stale_entity(e: EntityRef) -> EntityRef {
        EntityRef::new(WorldEpoch::new(e.epoch().get() + 1), e.id())
    }

    fn stale_player(p: PlayerRef) -> PlayerRef {
        let e = p.entity();
        mod_api::__private::game::player_ref(stale_entity(e), p.uuid())
    }

    #[test]
    #[ignore = "daily"]
    fn rolls_live_death_context_without_dropping() {
        let mut resources = None;
        let dir = tempfile::tempdir().unwrap();
        let mut game = test_game(&mut resources, dir.path());
        let level = game.level(game.dim.id()).unwrap();
        let player = level.online_players(&game).unwrap()[0];
        let player_entity = player.entity();

        // Summon a pig, two zombies (for distinct same-type causing/direct), and a rider zombie.
        let pig_id = game
            .summon(
                game.dim.id(),
                "minecraft:pig",
                [8.5, 100.0, 8.5],
                Default::default(),
            )
            .unwrap();
        let z1_id = game
            .summon(
                game.dim.id(),
                "minecraft:zombie",
                [10.5, 100.0, 8.5],
                Default::default(),
            )
            .unwrap();
        let z2_id = game
            .summon(
                game.dim.id(),
                "minecraft:zombie",
                [11.5, 100.0, 8.5],
                Default::default(),
            )
            .unwrap();
        let pig = game.entity(pig_id).unwrap();
        let z1 = game.entity(z1_id).unwrap();
        let z2 = game.entity(z2_id).unwrap();

        let rng_before = game.world.random.clone();
        let drops_before = game.dropped.len();
        let orbs_before = game.orbs.len();

        // 1. Pig's own death loot with player killer and explicit seed:
        //    entity stays alive, no drops or XP spawned, world RNG untouched, same seed agrees.
        let first = pig
            .roll_death_loot(
                &mut game,
                "minecraft:player_attack",
                Some(player_entity),
                Some(player_entity),
                Some(player),
                None,
                Some(42),
            )
            .unwrap();
        let second = pig
            .roll_death_loot(
                &mut game,
                "minecraft:player_attack",
                Some(player_entity),
                Some(player_entity),
                Some(player),
                None,
                Some(42),
            )
            .unwrap();
        assert_eq!(
            first, second,
            "same explicit seed must produce identical loot"
        );
        assert!(
            !first.is_empty(),
            "adult pig death loot should contain porkchop"
        );
        assert!(
            game.mobs.iter().any(|m| m.id == pig_id && m.health > 0.0),
            "pig must stay alive"
        );
        assert_eq!(game.dropped.len(), drops_before, "no item drops spawned");
        assert_eq!(game.orbs.len(), orbs_before, "no XP orbs spawned");
        assert_eq!(
            game.world.random.clone().next_long(),
            rng_before.clone().next_long(),
            "explicit seed must not advance world random"
        );

        // 2. Saved DeathLootTable and DeathLootTableSeed on the pig.
        {
            let mob = game.mobs.iter_mut().find(|m| m.id == pig_id).unwrap();
            mob.extra.death_loot_table = Some("test:saved".into());
            mob.extra.death_table_seed = 999;
        }
        let saved_a = pig
            .roll_death_loot(&mut game, "minecraft:generic", None, None, None, None, None)
            .unwrap();
        let saved_b = pig
            .roll_death_loot(&mut game, "minecraft:generic", None, None, None, None, None)
            .unwrap();
        assert_eq!(
            saved_a, saved_b,
            "saved nonzero seed must agree across previews"
        );
        assert_eq!(saved_a.len(), 1);
        assert_eq!(
            saved_a[0].item(),
            mod_api::__private::item_key("minecraft:cookie").unwrap()
        );

        // 3. Separate credited player + luck, distinct same-type causing/direct (is_direct=false),
        //    and vehicle predicate (z1 riding pig).
        if let Some(p) = game.player.as_mut() {
            let key = p.attributes.key("minecraft:luck").unwrap();
            let h = p.attributes.get_instance(Some(key)).unwrap().unwrap();
            p.attributes
                .edit(&h, |a, o| a.set_base_value(1.0, o))
                .unwrap();
        }
        if let Some(mob) = game.mobs.iter_mut().find(|m| m.id == z1_id) {
            mob.extra.mount = Some(pig_id);
        }
        let ctx_indirect = z1
            .roll_death_loot(
                &mut game,
                "minecraft:mob_attack",
                Some(z2),
                Some(z1),
                Some(player),
                Some("test:context"),
                Some(123),
            )
            .unwrap();
        let count_of = |stacks: &[mod_api::ItemStack], id: &str| -> u32 {
            let key = mod_api::__private::item_key(id).unwrap();
            stacks
                .iter()
                .filter(|s| s.item() == key)
                .map(|s| s.count())
                .sum()
        };
        assert_eq!(
            count_of(&ctx_indirect, "minecraft:emerald"),
            1,
            "killed_by_player"
        );
        assert_eq!(
            count_of(&ctx_indirect, "minecraft:gold_nugget"),
            3,
            "1 base + 2*1.0 luck"
        );
        assert_eq!(
            count_of(&ctx_indirect, "minecraft:diamond"),
            0,
            "distinct same-type causing/direct must not be direct"
        );
        assert_eq!(
            count_of(&ctx_indirect, "minecraft:saddle"),
            1,
            "vehicle predicate sees pig"
        );

        let ctx_direct = z1
            .roll_death_loot(
                &mut game,
                "minecraft:mob_attack",
                Some(z1),
                Some(z1),
                None,
                Some("test:context"),
                Some(123),
            )
            .unwrap();
        assert_eq!(
            count_of(&ctx_direct, "minecraft:emerald"),
            0,
            "no player credit"
        );
        assert_eq!(
            count_of(&ctx_direct, "minecraft:gold_nugget"),
            1,
            "no player luck"
        );
        assert_eq!(
            count_of(&ctx_direct, "minecraft:diamond"),
            1,
            "same entity is direct"
        );

        // 4. Typed refusals.
        assert_eq!(
            stale_entity(pig).roll_death_loot(
                &mut game,
                "minecraft:generic",
                None,
                None,
                None,
                None,
                Some(1)
            ),
            Err(DeathLootRefusal::StaleEntity)
        );
        assert_eq!(
            pig.roll_death_loot(
                &mut game,
                "minecraft:not_a_damage_type",
                None,
                None,
                None,
                None,
                Some(1)
            ),
            Err(DeathLootRefusal::UnknownDamageType)
        );
        assert_eq!(
            pig.roll_death_loot(
                &mut game,
                "minecraft:generic",
                Some(stale_entity(z1)),
                None,
                None,
                None,
                Some(1)
            ),
            Err(DeathLootRefusal::StaleDirect)
        );
        assert_eq!(
            pig.roll_death_loot(
                &mut game,
                "minecraft:generic",
                None,
                Some(stale_entity(z1)),
                None,
                None,
                Some(1)
            ),
            Err(DeathLootRefusal::StaleCausing)
        );
        assert_eq!(
            pig.roll_death_loot(
                &mut game,
                "minecraft:generic",
                None,
                None,
                Some(stale_player(player)),
                None,
                Some(1)
            ),
            Err(DeathLootRefusal::StalePlayer)
        );
        assert_eq!(
            pig.roll_death_loot(
                &mut game,
                "minecraft:generic",
                None,
                None,
                None,
                Some("test:missing"),
                Some(1)
            ),
            Err(DeathLootRefusal::UnknownTable)
        );
        let orb_id = game
            .summon(
                game.dim.id(),
                "minecraft:experience_orb",
                [8.5, 100.0, 8.5],
                Default::default(),
            )
            .unwrap();
        let orb_ref = game.entity(orb_id).unwrap();
        assert_eq!(
            orb_ref.roll_death_loot(
                &mut game,
                "minecraft:generic",
                None,
                None,
                None,
                None,
                Some(1)
            ),
            Err(DeathLootRefusal::NotLiving)
        );

        // 5. Client refusal. The client fixture tracks no entity, but the
        // refusal precedes target resolution, so a current-epoch handle suffices.
        with_client_game(|client_game| {
            let client_pig =
                EntityRef::new(client_game.native_lifecycle.epoch().unwrap(), 4242);
            assert_eq!(
                client_pig.roll_death_loot(
                    client_game,
                    "minecraft:generic",
                    None,
                    None,
                    None,
                    None,
                    Some(1),
                ),
                Err(DeathLootRefusal::Client)
            );
        });
    }
}
