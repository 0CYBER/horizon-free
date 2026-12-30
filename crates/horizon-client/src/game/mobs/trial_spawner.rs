//! Trial spawners in the game: `TrialSpawner.tickServer` for every trial
//! spawner (`mobs::trial_spawner`), the block's state as it changes, the mobs
//! it adds and the rewards it ejects.
use super::{Game, natural_spawning::GameLevel, spawner::Planned};
use horizon_client::{
    Result,
    containers::BlockEntity,
    items::ItemStack,
    mobs::{
        Mob, Who,
        spawner::SpawnerSpawn,
        trial_spawner::{
            TRIAL_OMEN_TICKS_PER_LEVEL, TrialEvent, TrialPlayer, TrialSpawner, TrialSpawnerExt,
            TrialSpawnerLevel, TrialState, Uuid,
        },
    },
};
use horizon_core::nbt::Tag;
use horizon_core::{
    geometry::Vec3,
    random::{LegacyRandom, LevelRandom, RandomSource},
};
use std::collections::HashMap;

type Pos = (i32, i32, i32);

impl TrialSpawnerLevel for GameLevel<'_, '_> {
    fn game_time(&self) -> i64 {
        self.game.world.game_time
    }
    fn mob_spawning(&self) -> bool {
        self.game
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
    }
    fn players(&self) -> Vec<TrialPlayer> {
        let guests = self.game.lan_present().into_iter().map(|g| TrialPlayer {
            uuid: g.uuid,
            block: g.position.map(|v| v.floor() as i32),
            eye: g.eye,
            creative: g.creative,
            spectator: g.spectator,
            position: g.position,
            height: g.height,
            alive: g.alive,
            omen: g.omen,
        });
        if self.game.current_staff_vanished() {
            return guests.collect();
        }
        let (Some(p), Some(view)) = (self.game.player.as_ref(), self.game.player_view()) else {
            return guests.collect();
        };
        let host = TrialPlayer {
            uuid: self.game.acting_uuid(),
            block: [p.position.x, p.position.y, p.position.z].map(|v| v.floor() as i32),
            eye: view.eye,
            creative: self.game.creative,
            spectator: self.game.spectator(),
            position: [p.position.x, p.position.y, p.position.z],
            height: p.dimensions.height,
            alive: self.game.level.health > 0.0,
            omen: super::lan_mobs::omen_of(&self.game.potions.effects),
        };
        std::iter::once(host).chain(guests).collect()
    }
    fn visual_hit(&self, from: [f64; 3], to: [f64; 3]) -> Option<[i32; 3]> {
        let v = |p: [f64; 3]| Vec3::new(p[0], p[1], p[2]);
        self.w.visual_hit(v(from), v(to))
    }
    fn entity_block(&self, uuid: Uuid) -> Option<[i32; 3]> {
        let (id, _) = self.game.persist.uuids.iter().find(|(_, u)| **u == uuid)?;
        if let Some(m) = self.game.mobs.iter().find(|m| m.id == *id) {
            return (!m.removed && m.alive())
                .then(|| [m.position.x, m.position.y, m.position.z].map(|v| v.floor() as i32));
        }
        // Any other family the spawner spawned (a stand, a boat, primed
        // TNT): `level.getEntity(uuid)` answers for every entity.
        let at = self
            .game
            .target_position(self.game.level_entity(*id as i32)?)?;
        Some(at.map(|v| v.floor() as i32))
    }
    fn entity_box(&self, uuid: Uuid) -> Option<([f64; 3], f32)> {
        let (id, _) = self.game.persist.uuids.iter().find(|(_, u)| **u == uuid)?;
        if let Some(m) = self.game.mobs.iter().find(|m| m.id == *id) {
            let b = m.bounds();
            return (!m.removed && m.alive()).then(|| {
                (
                    [m.position.x, m.position.y, m.position.z],
                    (b.max_position().y - b.min_position().y) as f32,
                )
            });
        }
        let target = self.game.level_entity(*id as i32)?;
        let at = self.game.target_position(target)?;
        let height = self
            .game
            .registered_entity_dimensions(&self.game.target_type(target))?[1];
        Some((at, height))
    }
    fn no_block_collision(&self, block: [i32; 3]) -> bool {
        self.w
            .block_collision_boxes(block[0], block[1], block[2])
            .is_empty()
    }
    fn loot_items(&self, table: &str, seed: i64) -> Vec<ItemStack> {
        let Some(loot) = self.game.server_loot.get() else {
            return Vec::new();
        };
        loot.roll_split(table, &mut LegacyRandom::new(seed))
            .iter()
            .map(horizon_client::structure_blocks::loot_item_with_components)
            .collect()
    }
    fn seed(&self) -> i64 {
        self.game.level.seed
    }
}

impl Game<'_> {
    /// The server tick of the trial spawner at `key`. Its client tick comes
    /// after every block entity's.
    pub(super) fn tick_trial_spawner(&mut self, key: Pos) -> Result<()> {
        let Some((current, ominous)) = self.trial_spawner_block(key) else {
            return Ok(());
        };
        // Most ticks of most spawners only wait: no level to build for them.
        if matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::TrialSpawner(s))
                if s.waits(self.world.game_time, [key.0, key.1, key.2], current, ominous)
        ) {
            return Ok(());
        }
        let Some((lease, BlockEntity::TrialSpawner(mut spawner))) =
            self.world.block_entities.take(&key)
        else {
            return Ok(());
        };
        let result = self.server_tick_trial_spawner(key, &mut spawner, current, ominous);
        self.world
            .block_entities
            .put(lease, BlockEntity::TrialSpawner(spawner));
        result
    }
    /// What the LAN encoder builds update tags from beyond the block entity:
    /// the mods' hook (`api_block_entity_update_tag`), and the block
    /// states with `trial_spawner_state=active`, the only ones whose tag
    /// holds `next_mob_spawns_at` (`TrialSpawnerStateData.getUpdateTag`).
    pub(super) fn lan_update_tag_sources(
        &self,
        encoder: &mut horizon_client::lan::chunks::ChunkEncoder,
    ) {
        if let Some(level) = self.level(self.dim.id()) {
            encoder.mod_level = level;
        }
        encoder.mod_update_tag = Some(|pos, level, entity| {
            let mut tag = None;
            Game::api_block_entity_update_tag(pos, level, entity, &mut tag);
            tag
        });
        let registry = &self.pack.assets.registry;
        encoder.trial_active = (0..registry.len() as u32)
            .filter(|&i| {
                registry
                    .state(horizon_world::registry::BlockStateId(i))
                    .is_some_and(|b| {
                        b.name == "minecraft:trial_spawner"
                            && b.properties
                                .get("trial_spawner_state")
                                .is_some_and(|s| s == TrialState::Active.name())
                    })
            })
            .collect();
    }
    /// The trial spawner block at `key`: its state and ominous flag.
    pub(super) fn trial_spawner_block(&self, key: Pos) -> Option<(TrialState, bool)> {
        let block = self.pack.assets.registry.state(self.trial_block(key))?;
        if horizon_client::block_entity_types::factory_block(&block.name)
            != "minecraft:trial_spawner"
        {
            return None;
        }
        let state = block
            .properties
            .get("trial_spawner_state")
            .and_then(|s| TrialState::from_name(s))
            .unwrap_or_default();
        Some((
            state,
            block.properties.get("ominous").is_some_and(|v| v == "true"),
        ))
    }
    pub(super) fn server_tick_trial_spawner(
        &mut self,
        key: Pos,
        spawner: &mut TrialSpawner,
        current: TrialState,
        ominous: bool,
    ) -> Result<()> {
        let pos = [key.0, key.1, key.2];
        let mut random = std::mem::replace(
            &mut self.world.random,
            LevelRandom::for_level(LegacyRandom::new(0)),
        );
        let mut sequences = std::mem::take(&mut self.rand_sequences);
        let mut events = Vec::new();
        let mut planned: Vec<Planned> = Vec::new();
        let source = Some(mod_api::SpawnSource::Block(mod_api::BlockPos::new(
            key.0, key.1, key.2,
        )));
        let mut uuids: Vec<(u32, Uuid)> = Vec::new();
        let mut ejected: Vec<(ItemStack, [f64; 3])> = Vec::new();
        let extras: (Vec<Mob>, Vec<(u32, u32)>);
        let next = {
            let mut level = self.natural_level();
            level.spawner = Some(mod_api::Spawner::Trial {
                pos: mod_api::BlockPos::new(key.0, key.1, key.2),
            });
            let loot = self.server_loot.get();
            let seed = self.level.seed;
            let mut spawn = |l: &GameLevel, rng: &mut LevelRandom, r: &SpawnerSpawn| {
                let added = l.game.plan_spawner_mob(l, r, source, &mut planned, rng)?;
                let uuid = match planned.last_mut() {
                    Some(Planned::Loaded(Tag::Compound(tag), _, _))
                    | Some(Planned::LoadedEntity(Tag::Compound(tag), _)) => {
                        let tag_uuid =
                            horizon_client::entity_nbt::uuid(&Tag::Compound(tag.clone()));
                        tag_uuid.unwrap_or_else(|| {
                            let uuid = horizon_client::save::random_uuid();
                            tag.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
                            uuid
                        })
                    }
                    _ => horizon_client::save::random_uuid(),
                };
                uuids.push((added.id, uuid));
                Some(uuid)
            };
            // TrialSpawner.ejectReward: the table's items, each thrown up out
            // of the spawner (DefaultDispenseItemBehavior.spawnItem, accuracy 2).
            let mut eject = |table: &str, random: &mut LevelRandom| {
                let Some(loot) = &loot else {
                    return false;
                };
                let drops = match loot.random_sequence(table) {
                    Some(s) => loot.roll_split(table, sequences.get(s, seed)),
                    None => loot.roll_split(table, random),
                };
                for stack in &drops {
                    // The power, which only scales the direction's x and z (0 going up).
                    random.next_double();
                    let spread = 0.017_227_5 * 2.0;
                    let v = [
                        random.triangle(0.0, spread),
                        random.triangle(0.2, spread),
                        random.triangle(0.0, spread),
                    ];
                    ejected.push((
                        horizon_client::structure_blocks::loot_item_with_components(stack),
                        v,
                    ));
                }
                !drops.is_empty()
            };
            let state = spawner.server_tick(
                &level,
                &mut random,
                pos,
                current,
                ominous,
                &mut spawn,
                &mut eject,
                &mut events,
            );
            extras = (
                std::mem::take(&mut *level.spawned.borrow_mut()),
                std::mem::take(&mut *level.rides.borrow_mut()),
            );
            state
        };
        self.world.random = random;
        self.rand_sequences = sequences;
        let (created, rides) = extras;
        let ids = self.add_planned(planned, created, rides);
        let mut by_uuid = HashMap::new();
        for (provisional, uuid) in uuids {
            if let Some(id) = ids.get(&provisional) {
                self.persist.uuids.insert(*id, uuid);
                by_uuid.insert(uuid, *id);
            }
        }
        let center = pos.map(|v| f64::from(v) + 0.5);
        // Vec3.atBottomCenterOf(pos).relative(UP, 1.2), lowered by spawnItem.
        let above = [center[0], center[1] + 0.7 - 0.125, center[2]];
        for (stack, v) in ejected {
            self.spawn_item_thrown(stack, above, v);
        }
        if next != current || ominous != spawner.is_ominous {
            self.set_trial_spawner_state(key, next, spawner.is_ominous)?;
        }
        for event in events {
            match event {
                TrialEvent::BlockUpdated => self.mark_block_entity_updated(key),
                TrialEvent::LevelEvent(id, at, data) => self.level_event_at(id, at, data),
                TrialEvent::Sound(name) => {
                    self.audio
                        .play(&format!("minecraft:{name}"), Some(center), 1.0, 1.0)
                }
                // Written with the state above.
                TrialEvent::OminousSet(_) => {}
                TrialEvent::EntityPlace(uuid, at) => {
                    let who = by_uuid.get(&uuid).map(|id| Who::Mob(*id));
                    self.post_block_game_event("minecraft:entity_place", at, who, None);
                }
                TrialEvent::TrialOmen(uuid) => self.bad_omen_to_trial_omen(uuid),
                TrialEvent::Discard(uuid) => {
                    let (at, dropped) = {
                        let id = self
                            .persist
                            .uuids
                            .iter()
                            .find(|(_, u)| **u == uuid)
                            .map(|(id, _)| *id);
                        if let Some(id) = id
                            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                        {
                            // A mob: its preserved equipment drops, as before.
                            let at = m.position;
                            let dropped = horizon_client::mobs::drops::drop_preserved_equipment(m);
                            m.removed = true;
                            (Some(at), dropped)
                        } else if let Some(id) = id {
                            // Any other family: the entity leaves its own
                            // list (no preserved equipment to drop).
                            let at = self
                                .level_entity(id as i32)
                                .and_then(|t| self.target_position(t))
                                .map(|p| Vec3::new(p[0], p[1], p[2]));
                            self.take_passenger_entities(&[id], false);
                            (at, Vec::new())
                        } else {
                            (None, Vec::new())
                        }
                    };
                    if let Some(at) = at {
                        for stack in dropped {
                            self.spawn_at_location(at, 0.0, stack);
                        }
                    }
                }
                TrialEvent::SoundAt(name, at, pitch) => self.audio.play(
                    &format!("minecraft:{name}"),
                    Some(at.map(|v| f64::from(v) + 0.5)),
                    1.0,
                    pitch,
                ),
                TrialEvent::ItemSpawner {
                    item,
                    position,
                    delay,
                } => self.add_ominous_item_spawner(item, position, delay),
            }
        }
        Ok(())
    }
    /// `setState` (and `removeOminous`): the block's state and ominous flag.
    pub(super) fn set_trial_spawner_state(
        &mut self,
        key: Pos,
        state: TrialState,
        ominous: bool,
    ) -> Result<()> {
        let current = self.world.block(key.0, key.1, key.2);
        let Some(mut block) = self.pack.assets.registry.state(current).cloned() else {
            return Ok(());
        };
        block
            .properties
            .insert("trial_spawner_state".into(), state.name().into());
        block
            .properties
            .insert("ominous".into(), ominous.to_string());
        let id = self.pack.assets.registry.resolve(&block)?;
        self.level_set([key.0, key.1, key.2], id)
    }
    /// `transformBadOmenIntoTrialOmen`: Bad Omen becomes Trial Omen, 15
    /// minutes per level, with Trial Omen's sound when it is new. `uuid` is
    /// the player found: the one in the game's frame, else a guest.
    fn bad_omen_to_trial_omen(&mut self, uuid: Uuid) {
        // The player in place, whose effects are the game's. A spawner ticks
        // outside any turn: on a server nobody is in place, and `acting_uuid`
        // still names the world's owner, who is one of its guests.
        let in_place = self.player.as_ref().map(|_| self.acting_uuid());
        let guests = self.lan.iter().flat_map(|host| {
            host.hub
                .guests
                .iter()
                .map(|g| (g.conn, horizon_client::lan::playerdata::uuid_ints(g.uuid)))
        });
        // MobEffect.onEffectAdded plays at the player's feet.
        let feet = match omen_holder(uuid, in_place, self.lan_acting, guests) {
            Some(OmenHolder::InPlace) => {
                let added = transform_bad_omen(&mut self.potions.effects);
                self.player
                    .as_ref()
                    .filter(|_| added)
                    .map(|p| [p.position.x, p.position.y, p.position.z])
            }
            Some(OmenHolder::Guest(index)) => {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.guests.update(index, |guest| {
                    transform_bad_omen(&mut guest.effects).then_some(guest.position)
                })
            }
            None => return,
        };
        if let Some(at) = feet {
            self.audio
                .play("minecraft:event.mob_effect.trial_omen", Some(at), 1.0, 1.0);
        }
    }
    /// `sendBlockUpdated` of a block entity: the clients load its new update tag.
    pub(super) fn mark_block_entity_updated(&mut self, key: Pos) {
        self.world
            .path_type_block_updated(horizon_core::position::BlockPos::new(key.0, key.1, key.2));
        if let Some(log) = self.world.block_log.as_mut() {
            log.push(key);
        }
        self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
    }
}

/// Whose effects `transformBadOmenIntoTrialOmen` changes.
#[derive(Debug, PartialEq)]
enum OmenHolder {
    /// The game's own: the player found is the one in place.
    InPlace,
    /// The record of the guest at this index of the hub's list.
    Guest(usize),
}

/// Whose effects hold the omen of the player `uuid` a trial spawner found:
/// the game's own while that player is in place (`in_place`: the UUID of the
/// guest whose turn runs, or of the window's player; none when nobody is in
/// place), else the record of the guest with that UUID among `guests` (each
/// one's connection and UUID), past the acting one (`acting`), whose record
/// lags behind the game's. A server has no player of its own: outside a turn,
/// its world's owner is a guest like any other.
fn omen_holder(
    uuid: Uuid,
    in_place: Option<Uuid>,
    acting: Option<u32>,
    guests: impl IntoIterator<Item = (u32, Uuid)>,
) -> Option<OmenHolder> {
    if in_place == Some(uuid) {
        return Some(OmenHolder::InPlace);
    }
    guests
        .into_iter()
        .position(|(conn, g)| g == uuid && Some(conn) != acting)
        .map(OmenHolder::Guest)
}

/// Swap Bad Omen for Trial Omen on `effects`; true when Trial Omen is new.
fn transform_bad_omen(effects: &mut horizon_client::effects::PlayerEffects) -> bool {
    let Some(amplifier) = effects.amplifier("bad_omen") else {
        return false;
    };
    effects.list.retain(|e| e.id != "bad_omen");
    let new = effects.get("trial_omen").is_none();
    effects.add(horizon_client::effects::EffectInstance::new(
        "trial_omen",
        TRIAL_OMEN_TICKS_PER_LEVEL * (amplifier + 1),
        0,
    ));
    new
}

#[cfg(test)]
mod omen_tests {
    use super::*;
    use horizon_client::{
        effects::{EffectInstance, PlayerEffects},
        mobs::trial_spawner::Omen,
    };

    #[test]
    fn bad_omen_becomes_trial_omen_per_level() {
        let omen_of = super::super::lan_mobs::omen_of;
        let mut e = PlayerEffects::default();
        assert_eq!(omen_of(&e), None);
        e.add(EffectInstance::new("bad_omen", 100, 1));
        assert_eq!(omen_of(&e), Some(Omen::Bad));
        assert!(transform_bad_omen(&mut e));
        assert!(e.get("bad_omen").is_none());
        assert_eq!(
            e.get("trial_omen").unwrap().duration,
            TRIAL_OMEN_TICKS_PER_LEVEL * 2
        );
        assert_eq!(omen_of(&e), Some(Omen::Trial));
        assert!(!transform_bad_omen(&mut e));
    }

    /// `transformBadOmenIntoTrialOmen` changes the found player's own
    /// effects. A spawner ticks outside any turn, and a server has no player
    /// of its own: single player's owner (`level.player_uuid`, which
    /// `acting_uuid` still answers there) is one of its guests, so their
    /// record must change, or their Bad Omen stays and Trial Omen never
    /// comes. Only a player in place has their effects on the game.
    #[test]
    fn a_trial_spawner_turns_the_omen_of_the_guest_it_found() {
        const OWNER: Uuid = [0, 0, 0, 1];
        const OTHER: Uuid = [0, 0, 0, 2];
        let guests = [(7, OTHER), (9, OWNER)];
        // Outside any turn nobody is in place: the owner's record.
        assert_eq!(
            omen_holder(OWNER, None, None, guests),
            Some(OmenHolder::Guest(1))
        );
        // The owner's own turn: their effects are on the game.
        assert_eq!(
            omen_holder(OWNER, Some(OWNER), Some(9), guests),
            Some(OmenHolder::InPlace)
        );
        // Another guest's turn: still the owner's record.
        assert_eq!(
            omen_holder(OWNER, Some(OTHER), Some(7), guests),
            Some(OmenHolder::Guest(1))
        );
        assert_eq!(omen_holder([0, 0, 0, 3], None, None, guests), None);
    }
}

#[cfg(test)]
mod nonmob_tests {
    use super::*;
    use horizon_client::{
        effects::EffectInstance,
        mobs::{
            spawner::{SpawnData, SpawnDataExt},
            trial_spawner::TrialSpawnerLevel,
        },
    };

    const AT: (i32, i32, i32) = (2, 70, 2);

    /// A survival player near the spawner and empty lit chunks around the
    /// origin, as the trial spawner check tests set up.
    fn world(game: &mut Game<'_>) {
        use horizon_client::chunk::Chunk;
        use std::sync::Arc;
        game.load_entity_types();
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 70.0, 0.5))
                .unwrap(),
        );
        for cx in -2..=4 {
            for cz in -2..=4 {
                let mut chunk = Chunk::empty(cx, cz);
                chunk.lit = true;
                game.world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
    }
    fn spawner(kind: &str) -> TrialSpawner {
        let mut entity = horizon_core::nbt::Compound::new();
        entity.insert("id".into(), Tag::String(kind.into()));
        TrialSpawner {
            next_spawn_data: Some(SpawnData::new(entity, None, None)),
            ..Default::default()
        }
    }
    fn tick(game: &mut Game<'_>, spawner: &mut TrialSpawner) {
        game.world.random.set_seed(9);
        game.server_tick_trial_spawner(AT, spawner, TrialState::Active, false)
            .unwrap();
    }
    /// The one tracked uuid and where the level answers it now sits.
    fn tracked(game: &Game<'_>, spawner: &TrialSpawner) -> (Uuid, [f64; 3], f32) {
        assert_eq!(spawner.current_mobs.len(), 1, "one tracked spawn");
        let uuid = spawner.current_mobs[0];
        let level = game.natural_level();
        let block = level.entity_block(uuid).expect("tracked alive by uuid");
        let (at, height) = level.entity_box(uuid).expect("tracked box by uuid");
        assert_eq!(block, at.map(|v| v.floor() as i32));
        (uuid, at, height)
    }

    /// A tick `waits` answers for is one the full tick does nothing in, whatever the level: near
    /// and far players, trials allowed or not, each state, ominous or not, with and without
    /// statistics, over two rounds of the clock that looks for players.
    #[test]
    #[ignore = "daily"]
    fn a_waiting_tick_is_one_the_full_tick_does_nothing_in() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            world(game);
            let plain = spawner("minecraft:zombie");
            let mut kinds = vec![plain.clone(), TrialSpawner::default()];
            for edit in [
                (|s| s.total_mobs_spawned = 2) as fn(&mut TrialSpawner),
                |s| s.next_mob_spawns_at = 9,
                |s| s.cooldown_ends_at = 25,
                |s| s.detected_players = vec![[1, 2, 3, 4]],
                |s| s.current_mobs = vec![[1, 2, 3, 4]],
                |s| {
                    s.cooldown_ends_at = 25;
                    s.is_ominous = true;
                },
            ] {
                let mut s = plain.clone();
                edit(&mut s);
                kinds.push(s);
            }
            let block = game
                .pack
                .assets
                .registry
                .default_state("minecraft:trial_spawner")
                .unwrap();
            let mut waited = [0; 2];
            for (difficulty, x) in [(2, 0.5), (0, 0.5), (2, 50.5)] {
                game.ui.difficulty = difficulty;
                game.player.as_mut().unwrap().position = Vec3::new(x, 70.0, 0.5);
                for before in &kinds {
                    for state in [
                        TrialState::Inactive,
                        TrialState::WaitingForPlayers,
                        TrialState::Active,
                        TrialState::WaitingForRewardEjection,
                        TrialState::EjectingReward,
                        TrialState::Cooldown,
                    ] {
                        for (time, ominous) in (0..40).flat_map(|t| [(t, false), (t, true)]) {
                            if !before.waits(time, [AT.0, AT.1, AT.2], state, ominous) {
                                continue;
                            }
                            waited[usize::from(state == TrialState::Cooldown)] += 1;
                            game.world.set(AT.0, AT.1, AT.2, block).unwrap();
                            game.world.game_time = time;
                            game.world.random.set_seed(9);
                            let mut after = before.clone();
                            game.server_tick_trial_spawner(AT, &mut after, state, ominous)
                                .unwrap();
                            assert_eq!(&after, before, "{state:?} at {time}");
                            assert_eq!(game.world.block(AT.0, AT.1, AT.2), block);
                            let drawn = game.world.random.next_int();
                            game.world.random.set_seed(9);
                            assert_eq!(drawn, game.world.random.next_int());
                        }
                    }
                }
            }
            assert!(waited[0] >= 3 * 38 && waited[1] > 0, "{waited:?}");
        });
    }

    /// Spawn data naming an armor stand: the stand spawns once, the spawner
    /// tracks it by uuid, and turning ominous discards it from its list.
    #[test]
    #[ignore = "daily"]
    fn a_trial_spawner_spawns_tracks_and_discards_an_armor_stand() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            world(game);
            let mut spawner = spawner("minecraft:armor_stand");
            tick(game, &mut spawner);
            assert_eq!(game.armor_stands.len(), 1, "the named stand spawns");
            let stand = game.armor_stands.iter().next().unwrap();
            let (id, at) = (stand.id, stand.position);
            assert_eq!(game.persist.uuids.get(&id), spawner.current_mobs.first());
            let (uuid, tracked_at, height) = tracked(game, &spawner);
            assert_eq!(tracked_at, [at.x, at.y, at.z]);
            assert!((height - 1.975).abs() < 1e-6, "stand height {height}");
            tick(game, &mut spawner);
            assert_eq!(game.armor_stands.len(), 1, "spawns once");
            assert_eq!(spawner.total_mobs_spawned, 1);

            // Bad Omen in the detect slot: the spawner turns ominous and
            // discards what it tracked (`resetAfterBecomingOminous`). Its
            // block is in place for the state change the tick writes.
            let block = game
                .pack
                .assets
                .registry
                .default_state("minecraft:trial_spawner")
                .unwrap();
            game.world.set(AT.0, AT.1, AT.2, block).unwrap();
            game.potions
                .effects
                .add(EffectInstance::new("bad_omen", 100, 0));
            let packed = horizon_core::position::BlockPos::new(AT.0, AT.1, AT.2).pack();
            game.world.game_time = (20 - packed.rem_euclid(20)) % 20;
            tick(game, &mut spawner);
            assert!(game.armor_stands.is_empty(), "discard removes the stand");
            assert!(spawner.current_mobs.is_empty());
            let level = game.natural_level();
            assert_eq!(level.entity_block(uuid), None);
        });
    }

    /// Spawn data naming a boat: the boat spawns once and is tracked by uuid.
    #[test]
    #[ignore = "daily"]
    fn a_trial_spawner_spawns_and_tracks_a_boat() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            world(game);
            let mut spawner = spawner("minecraft:oak_boat");
            tick(game, &mut spawner);
            assert_eq!(game.boats.len(), 1, "the named boat spawns");
            let boat = game.boats.iter().next().unwrap();
            assert_eq!(&*boat.wood, "oak");
            let (id, at) = (boat.id, boat.position);
            assert_eq!(game.persist.uuids.get(&id), spawner.current_mobs.first());
            let (_, tracked_at, height) = tracked(game, &spawner);
            assert_eq!(tracked_at, [at.x, at.y, at.z]);
            assert!((height - 0.5625).abs() < 1e-6, "boat height {height}");
            tick(game, &mut spawner);
            assert_eq!(game.boats.len(), 1, "spawns once");
            assert_eq!(spawner.total_mobs_spawned, 1);
        });
    }

    /// Spawn data naming primed TNT: the TNT spawns once, loaded with the
    /// default fuse, and is tracked by uuid.
    #[test]
    #[ignore = "daily"]
    fn a_trial_spawner_spawns_and_tracks_primed_tnt() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            world(game);
            let mut spawner = spawner("minecraft:tnt");
            tick(game, &mut spawner);
            assert_eq!(game.tnts.len(), 1, "the named primed TNT spawns");
            let tnt = game.tnts.iter().next().unwrap();
            assert_eq!(tnt.fuse, 80, "PrimedTnt's default fuse");
            let (id, at) = (tnt.id, tnt.position);
            assert_eq!(game.persist.uuids.get(&id), spawner.current_mobs.first());
            let (_, tracked_at, height) = tracked(game, &spawner);
            assert_eq!(tracked_at, [at.x, at.y, at.z]);
            assert!((height - 0.98).abs() < 1e-6, "tnt height {height}");
            tick(game, &mut spawner);
            assert_eq!(game.tnts.len(), 1, "spawns once");
            assert_eq!(spawner.total_mobs_spawned, 1);
        });
    }

    /// A mob-table type keeps the mob path: finalized, persistent for a
    /// trial spawner, and tracked by uuid.
    #[test]
    #[ignore = "daily"]
    fn a_trial_spawner_still_spawns_a_mob_as_before() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            world(game);
            let mut spawner = spawner("minecraft:sulfur_cube");
            tick(game, &mut spawner);
            assert_eq!(game.mobs.len(), 1, "the mob spawns");
            assert!(game.mobs.iter().next().unwrap().persistent);
            let _ = tracked(game, &spawner);
            tick(game, &mut spawner);
            assert_eq!(game.mobs.len(), 1, "spawns once");
            assert_eq!(spawner.total_mobs_spawned, 1);
        });
    }
}
