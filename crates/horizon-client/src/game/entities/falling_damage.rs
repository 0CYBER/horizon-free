//! Landing impacts for falling blocks, before their placement/drop decision,
//! and `Block.fallOn` for every entity that isn't living.
use super::{FallingBlock, Game, Landing};
use horizon_client::{
    block_contact::{FallBreak, FallCell},
    blocks::Fluid,
    falling_block,
};
use horizon_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::{
    block_entity_push::BlockPushWorld,
    block_landing::{
        BlockLandingWorld, DamageSourceOwner, LandingDamage, LandingEntityKind, LandingEvent,
        LandingSound,
    },
    entity_move::MovementRecord,
    entity_obstruction::EntityIdentity,
    level::{LevelEvent, classes::Class},
    registry::BlockStateId,
};

/// An entity that isn't living, landing (`Entity.checkFallDamage` -> `Block.fallOn`).
/// Only farmland (the level random's draw), honey (the slide sound and entity
/// event 54) and the fall-damage calls reach one: it writes no block.
struct NonLivingLanding<'g, 'a> {
    game: &'g mut Game<'a>,
    id: u32,
    at: Vec3,
    bounds: Aabb,
    /// A falling block uses the distance. A minecart passes all three
    /// arguments of `causeFallDamage` to its riders.
    fall_damage: Option<(f64, f32, LandingDamage)>,
}
impl BlockPushWorld for NonLivingLanding<'_, '_> {
    type Error = String;
    fn collision_shape(&mut self, state: BlockStateId, p: BlockPos) -> Result<VoxelShape, String> {
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.game.world,
            binding: self.game.collision,
            subject: None,
        };
        self.game
            .collision
            .collision_shape(&mut scene, state, [p.x, p.y, p.z])
            .map_err(|e| e.to_string())
    }
    fn entities(&mut self, _: Aabb) -> Result<Vec<EntityIdentity>, String> {
        Ok(Vec::new())
    }
    fn entity_bounds(&self, _: EntityIdentity) -> Aabb {
        self.bounds
    }
    fn teleport_relative(&mut self, _: EntityIdentity, _: Vec3) -> Result<(), String> {
        Ok(())
    }
}
impl BlockLandingWorld for NonLivingLanding<'_, '_> {
    type DamageSource = LandingDamage;
    type Sound = Option<&'static str>;
    fn is_server_level(&self) -> bool {
        true
    }
    fn is_client_side(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    // `level.getRandom()`.
    fn random_float(&mut self) -> Result<f32, String> {
        Ok(self.game.world.random.next_float())
    }
    fn random_int(&mut self, bound: i32) -> Result<i32, String> {
        self.game
            .world
            .random
            .next_int_bound(bound)
            .map_err(|e| e.to_string())
    }
    // Spawn protection holds back only a player (`ServerLevel.mayInteract`
    // restricts players; `block_landing` asks this only for the player
    // kind, and this adapter lands only `Other`): never held back.
    fn under_spawn_protection(&mut self, _: BlockPos) -> Result<bool, String> {
        Ok(false)
    }
    fn mob_griefing(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn entity_dimensions(&self) -> (f32, f32) {
        let size = self
            .bounds
            .max_position()
            .subtract(self.bounds.min_position());
        (size.x as f32, size.y as f32)
    }
    fn suppressing_bounce(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn damage_source(
        &mut self,
        _: DamageSourceOwner,
        source: LandingDamage,
    ) -> Result<LandingDamage, String> {
        Ok(source)
    }
    // `Entity.causeFallDamage` is false for all of these; a falling block's
    // override hurts what it lands in and a minecart's reaches its riders (the caller does both).
    fn cause_fall_damage(
        &mut self,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
    ) -> Result<bool, String> {
        self.fall_damage = Some((distance, modifier, source));
        Ok(false)
    }
    fn known_sound(&self, sound: LandingSound) -> Option<&'static str> {
        match sound {
            LandingSound::HoneySlide => Some("minecraft:block.honey_block.slide"),
            LandingSound::HoneyFall => Some("minecraft:block.honey_block.fall"),
            LandingSound::TurtleEggBreak => Some("minecraft:entity.turtle.egg_break"),
            LandingSound::ShelfMushroomBounce => None,
        }
    }
    fn living_fall_sound(&mut self, _: bool) -> Result<Option<&'static str>, String> {
        Ok(None)
    }
    // `Entity.playSound`: none from a silent entity, on `getSoundSource()` (NEUTRAL).
    fn entity_sound(
        &mut self,
        sound: Option<&'static str>,
        volume: f32,
        pitch: f32,
    ) -> Result<(), String> {
        if let Some(name) = sound
            && !self.game.entity_silent(self.id)
        {
            let at = [self.at.x, self.at.y, self.at.z];
            self.game.audio.play_on(6, name, Some(at), volume, pitch);
        }
        Ok(())
    }
    fn block_sound(
        &mut self,
        _: BlockPos,
        _: Option<&'static str>,
        _: f32,
        _: f32,
    ) -> Result<(), String> {
        Ok(())
    }
    // `Level.broadcastEntityEvent`.
    fn broadcast_entity_event(&mut self, event: u8) -> Result<(), String> {
        let at = [self.at.x, self.at.y, self.at.z];
        self.game.lan_entity_event(self.id as i32, event as i8, at);
        Ok(())
    }
    fn destroy_block(&mut self, _: BlockPos, _: bool) -> Result<bool, String> {
        Ok(false)
    }
    fn set_block(&mut self, _: BlockPos, _: BlockStateId, _: u32) -> Result<bool, String> {
        Ok(false)
    }
    fn block_event(
        &mut self,
        _: LandingEvent,
        _: BlockPos,
        _: BlockStateId,
        _: bool,
    ) -> Result<(), String> {
        Ok(())
    }
    fn level_event(&mut self, _: i32, _: BlockPos, _: i32) -> Result<(), String> {
        Ok(())
    }
}

impl Game<'_> {
    /// `Entity.applyEffectsFromBlocks` for a free rocket or an experience orb.
    /// A resetting block forgets the old fall, then the recorded drop counts,
    /// then `EntityFluidInteraction.getFallDistanceMultiplier` scales the sum.
    pub(super) fn fall_after_move(
        &self,
        fall: f64,
        movement: MovementRecord,
        bounds_at: impl Fn(Vec3) -> Aabb,
        in_water: bool,
        in_lava: bool,
    ) -> f64 {
        let dy = movement.to.y - movement.from.y;
        if in_water || (fall == 0.0 && dy >= 0.0) {
            return 0.0;
        }
        let broken = self.fall_break(movement, bounds_at);
        if broken.water {
            return 0.0;
        }
        let mut fall = if broken.reset { 0.0 } else { fall };
        if dy < 0.0 {
            fall -= dy;
        }
        if in_lava { fall * 0.5 } else { fall }
    }
    /// `Block.fallOn` for entity `id`, which isn't living, landing at `at`
    /// (its box `bounds`) after falling `fall`, at `getOnPosLegacy` in its
    /// supporting column. Returns the arguments it called
    /// `causeFallDamage` with: none on powder snow, the fall plus 2.5 on a
    /// stalagmite's tip, half on a bed. A client runs none of it.
    pub(super) fn non_living_fall_on(
        &mut self,
        id: u32,
        at: Vec3,
        bounds: Aabb,
        support: Option<BlockPos>,
        fall: f64,
    ) -> Option<(f64, f32, LandingDamage)> {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return None;
        }
        let pos = self.legacy_on_pos(at, support);
        let state = self.world.block(pos.x, pos.y, pos.z);
        let motion = self.motion;
        let mut landing = NonLivingLanding {
            game: self,
            id,
            at,
            bounds,
            fall_damage: None,
        };
        if let Err(e) =
            motion
                .landing
                .fall_on(&mut landing, state, pos, LandingEntityKind::Other, fall)
        {
            log::warn!("Horizon: fallOn: {e}");
        }
        landing.fall_damage
    }
    /// What breaks the fall of an entity that isn't living along `movement`
    /// (`Entity.checkInsideBlocks`, before the fall is updated and checked).
    pub(super) fn fall_break(
        &self,
        movement: MovementRecord,
        bounds_at: impl Fn(Vec3) -> Aabb,
    ) -> FallBreak {
        self.fall_break_with(movement, bounds_at, |_| {})
    }
    /// Walk the same cells for a vehicle's additional block effects.
    pub(super) fn fall_break_with(
        &self,
        movement: MovementRecord,
        bounds_at: impl Fn(Vec3) -> Aabb,
        mut on_block: impl FnMut(&str),
    ) -> FallBreak {
        let resetting = &self.res.motion().fall_reset;
        FallBreak::along(movement, bounds_at, |at| {
            let name = &self
                .res
                .facts()
                .get(self.world.block(at.x, at.y, at.z))
                .name;
            on_block(name);
            FallCell {
                resets: resetting.contains(&**name),
                water: self
                    .fluid_height_of(at.x, at.y, at.z, Some(Fluid::Water))
                    .map(|(height, _)| FallCell::fluid_box(at, height)),
            }
        })
    }
    /// `FallingBlockEntity.causeFallDamage`: impact damage and anvil wear,
    /// before block effects and portal handling can transfer the entity.
    pub(super) fn falling_block_impact(&mut self, block: &mut FallingBlock, distance: f64) {
        // `FallingBlockEntity.causeFallDamage` asks the block's class
        // (`AnvilBlock`), never its name.
        let anvil = self.res.behaviours().is_anvil(block.state);
        // `SpeleothemBlock.getFallDamageSource`: pointed dripstone, sulfur spikes and icicles.
        let stalactite = (self.res.behaviours())
            .data(block.state)
            .is(Class::Speleothem);
        if let Some(impact) = block.damage.impact(distance) {
            if impact.amount > 0.0 {
                let mob_kind = if stalactite {
                    horizon_client::mobs::DamageKind::FallingStalactite
                } else if anvil {
                    horizon_client::mobs::DamageKind::FallingAnvil
                } else {
                    horizon_client::mobs::DamageKind::FallingBlock
                };
                let attack = horizon_client::health::Attack {
                    attacker: block.id as i32,
                    direct: Some(block.id as i32),
                    position: Some([block.position.x, block.position.y, block.position.z]),
                    ..Default::default()
                };
                let bounds = block.bounds();
                falling_block::hurt_mobs_with_kind(
                    crate::game::entity::damage_level_of!(self, &attack),
                    &mut self.mobs,
                    block.position,
                    bounds,
                    impact.amount,
                    mob_kind,
                );
                // Enderman.hurtServer: a falling block is no living attacker.
                if let Err(e) = self.settle_hurt_teleports() {
                    log::warn!("Horizon: falling block: enderman teleport: {e}");
                }
                let kind = if stalactite {
                    "minecraft:falling_stalactite"
                } else if anvil {
                    "minecraft:falling_anvil"
                } else {
                    "minecraft:falling_block"
                };
                self.falling_hurt_player(block.id, block.position, bounds, impact.amount, kind);
                if let Some(host) = self.lan.as_ref() {
                    let conns = host
                        .hub
                        .guests
                        .iter()
                        .filter(|g| {
                            host.hub.here(g)
                                && g.loaded
                                && !g.dead
                                && !g.creative()
                                && !g.spectator()
                                && bounds.intersects(super::lan_mobs::guest_bounds(g))
                        })
                        .map(|g| g.conn)
                        .collect::<Vec<_>>();
                    for conn in conns {
                        self.guest_hit_by(conn, |g| {
                            g.falling_hurt_player(
                                block.id,
                                block.position,
                                bounds,
                                impact.amount,
                                kind,
                            )
                        });
                    }
                }
            }
            // Wear asks `BlockTags.ANVIL`, the damage source the class.
            // Only a damaging anvil advances the block's own stream.
            if self.res.behaviours().is_anvil_tag(block.state)
                && impact.wear_chance > 0.0
                && block.random.next_float() < impact.wear_chance
                && let Some(mut state) = self.pack.assets.registry.state(block.state).cloned()
            {
                if falling_block::wear_anvil(&mut state) {
                    block.state = self
                        .pack
                        .assets
                        .registry
                        .resolve(&state)
                        .unwrap_or(block.state);
                } else {
                    block.damage.cancel_drop = true;
                }
            }
        }
    }

    /// `block_changed_by`: until the guard drops, block changes are the falling block's, its UUID
    /// the one it was loaded with or the one the server gives its id. None while nobody asks.
    pub(super) fn falling_block_cause(
        &mut self,
        block: &FallingBlock,
    ) -> Option<horizon_world::level::change_cause::Entered> {
        use horizon_world::level::change_cause::{ChangeCause, active, enter};
        active().then(|| {
            let words = match &block.saved {
                Some(saved) => saved.0,
                None => self.uuid_for(block.id),
            };
            let uuid = words
                .iter()
                .fold(0u128, |uuid, w| (uuid << 32) | u128::from(*w as u32));
            enter(ChangeCause::Entity {
                kind: "minecraft:falling_block".to_owned(),
                uuid,
            })
        })
    }

    /// `FallingBlockEntity.tick`: finish a landing, including the placed block
    /// entity and the carried `TileEntityData` applied through loadWithComponents.
    pub(super) fn finish_falling_block(&mut self, block: Box<FallingBlock>, pos: [i32; 3]) {
        // Fallable.onBrokenAfterFall: the anvil's level event, or a speleothem's
        // `getStalactiteLandingSound` (AnvilBlock and SpeleothemBlock send none
        // from a silent entity). Each is its class, not its name.
        let data = self.res.behaviours().data(block.state);
        let sound_event = [
            (Class::PointedDripstone, 1045),
            (Class::SulfurSpike, 1052),
            (Class::Icicle, 1055),
            (Class::Anvil, 1029),
        ]
        .into_iter()
        .find_map(|(class, event)| data.is(class).then_some(event));
        let silent = block.silent();
        if block.damage.cancel_drop {
            if let Some(id) = sound_event {
                if !silent {
                    self.level_events.push(LevelEvent::LevelEvent {
                        id,
                        pos: BlockPos::new(pos[0], pos[1], pos[2]),
                        data: 0,
                        source: None,
                    });
                }
            } else if data.is(Class::Brushable) {
                // BrushableBlock.onBrokenAfterFall.
                let at = BlockPos::new(pos[0], pos[1], pos[2]);
                self.level_events.push(LevelEvent::LevelEvent {
                    id: 2001,
                    pos: at,
                    data: block.state.0 as i32,
                    source: None,
                });
                self.level_events.push(LevelEvent::GameEvent {
                    pos: at,
                    event: "minecraft:block_destroy",
                    state: None,
                    sourceless: true,
                });
            }
            return;
        }
        let stuck_in_water = self.concrete_stuck_in_water(block.state, pos);
        let _landing_cause = self.falling_block_cause(&block);
        let landing = self.with_level(|b, level, ticks| {
            b.falling_block_landed(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                block.state,
                stuck_in_water,
                silent,
            )
        });
        if let Landing::Placed(state) = landing {
            let name = self.res.facts().get(state).name.clone();
            // LevelChunk.setBlockState creates the new block entity even when
            // the falling entity has no supplied data.
            let key = (pos[0], pos[1], pos[2]);
            // `new_block_entity_for_state` builds a level view first; most falling blocks
            // have no block entity to make in one.
            if !self.world.block_entities.stateful_entity(state.0)
                && let Some(mut entity) = self.new_block_entity(&name)
            {
                entity.apply_state_mode(
                    self.pack
                        .assets
                        .registry
                        .state(state)
                        .and_then(|s| s.properties.get("mode"))
                        .map(String::as_str),
                );
                self.world.block_entities.insert(key, entity);
            }
            if let Some(entity) = self.world.block_entities.get(&key) {
                let mut tag = horizon_client::save::block_entity_encode::encode(key, entity, &name);
                // FallingBlockEntity.tick copies each supplied field over the
                // new block entity's saved defaults before loadWithComponents.
                if let Some(horizon_core::nbt::Tag::Compound(carried)) = block
                    .saved
                    .as_ref()
                    .and_then(|saved| saved.1.get("TileEntityData"))
                    && let horizon_core::nbt::Tag::Compound(fields) = &mut tag
                {
                    fields.extend(carried.clone());
                    self.load_block_entity_nbt(pos, &horizon_client::snbt::to_snbt(&tag));
                }
            }
        }
        // FallingBlockEntity.tick: the players tracking the entity are told to
        // show the block for a moment, after the block update.
        if let Landing::Placed(state) = landing
            && block.id != 0
            && let Some(host) = &self.lan
        {
            host.hub.send_to_tracking(
                block.id as i32,
                &horizon_protocol::packets::play::Clientbound::AddTransientBlock(
                    horizon_protocol::packets::play::AddTransientBlock {
                        pos,
                        state: state.0 as i32,
                    },
                ),
            );
        }
        if matches!(landing, Landing::Broken)
            && block.drop_item
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
        {
            if let Some(id) = sound_event.filter(|_| !silent) {
                self.level_events.push(LevelEvent::LevelEvent {
                    id,
                    pos: BlockPos::new(pos[0], pos[1], pos[2]),
                    data: 0,
                    source: None,
                });
            }
            // FallingBlockEntity.tick: spawnAtLocation, from where the entity
            // came to rest (on top of a turtle egg, not inside its cell).
            self.drop_falling_block(block.state, block.position);
        }
    }
    fn falling_hurt_player(
        &mut self,
        entity: u32,
        position: Vec3,
        bounds: Aabb,
        amount: f32,
        kind: &str,
    ) {
        if self.creative || self.spectator() {
            return;
        }
        if self
            .player
            .as_ref()
            .is_none_or(|p| p.health.dead_or_dying() || !bounds.intersects(p.bounds()))
        {
            return;
        }
        let Some(id) = self.health_resources.damage.id(kind) else {
            return;
        };
        let attack = horizon_client::health::Attack {
            attacker: entity as i32,
            direct: Some(entity as i32),
            position: Some([position.x, position.y, position.z]),
            ..Default::default()
        };
        let outcome = self
            .hurt_player_equipment(id, amount, None, false, entity as i32, false, &attack, None)
            .unwrap_or_default();
        if outcome.hurt {
            // LivingEntity.hurtServer: ENTITY_HURT_PLAYER, the falling block
            // (`DamageSources.fallingBlock(this)` and the like) being both the
            // causing and the direct entity. Stashed for `record_combat` to
            // fire with the hurt's Criterion event, as in `hurt_player_from`.
            let block = horizon_client::advancements::EntityView {
                kind: "minecraft:falling_block".into(),
                position: [position.x, position.y, position.z],
                ..Default::default()
            };
            self.combat.criterion_views.push((
                horizon_client::advancements::DamageView {
                    kind: kind.to_owned(),
                    direct: Some(block.clone()),
                    is_direct: true,
                    source: Some(block),
                    original: amount,
                    actual: outcome.dealt,
                    blocked: false,
                },
                self.player_effect_views(),
            ));
        }
    }
}

impl FallingBlock {
    /// `Entity.isSilent`: a falling block keeps `Silent` in the tag it was
    /// summoned, loaded or `/data`-modified with.
    fn silent(&self) -> bool {
        self.saved
            .as_ref()
            .is_some_and(|saved| horizon_client::entity_nbt::flag(&saved.1, "Silent"))
    }
}

#[cfg(test)]
mod tests {
    use crate::game::{FallingBlock, Game, native_entity_refs::tests::with_game};
    use horizon_client::chunk::Chunk;
    use horizon_core::position::BlockPos;

    #[test]
    #[ignore = "daily"]
    fn only_damaging_hits_advance_the_anvils_wear_rolls() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let anvil = registry.default_state("minecraft:anvil").unwrap();
            let chipped = registry.default_state("minecraft:chipped_anvil").unwrap();
            horizon_client::random_source::repeat_seeds(1, || {
                assert!(game.spawn_falling_block(
                    game.dim.id(),
                    anvil,
                    [4.5, 80.0, 4.5],
                    [0.0; 3],
                    mod_api::Falling::default()
                ));
                let mut block = game.falling.remove(0);
                // After Mth.createInsecureUUID the first two 26.4.1 nextFloat
                // values are 0.1145344 and 0.0390506. A 2-block fall wears
                // at 0.10, so the first damaging hit misses and the next hits.
                game.falling_block_impact(&mut block, 1.0);
                game.falling_block_impact(&mut block, 2.0);
                assert_eq!(block.state, anvil);
                game.falling_block_impact(&mut block, 2.0);
                assert_eq!(block.state, chipped);
            });
        });
    }

    /// `AnvilBlock.onLand` / `onBrokenAfterFall` and
    /// `SpeleothemBlock.onBrokenAfterFall`: a silent falling block sends no
    /// land (1031) or break (1029, 1045) level event; a loud one does.
    #[test]
    #[ignore = "daily"]
    fn a_silent_falling_anvil_or_dripstone_lands_and_breaks_without_a_sound() {
        use horizon_core::nbt::Tag;
        use horizon_world::level::LevelEvent;
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let anvil = registry.default_state("minecraft:anvil").unwrap();
            // A falling stalactite tip: pointing down, nothing above to hang from.
            let dripstone = registry
                .id_by_properties(
                    "minecraft:pointed_dripstone",
                    &[
                        ("thickness", "tip"),
                        ("vertical_direction", "down"),
                        ("waterlogged", "false"),
                    ],
                )
                .unwrap();
            let air = registry.default_state("minecraft:air").unwrap();
            let block = |state, silent: bool, cancel_drop: bool| {
                let at = Vec3::new(0.5, 61.0, 0.5);
                let tag = Tag::Compound([("Silent".into(), Tag::Byte(i8::from(silent)))].into());
                let damage = horizon_client::falling_block::Damage {
                    cancel_drop,
                    ..Default::default()
                };
                FallingBlock {
                    random: FallingBlock::initial_random().0,
                    on_ground: true,
                    support: Default::default(),
                    attachment_lifetime: Default::default(),
                    rotation: [0.0; 2],
                    join: Default::default(),
                    id: 0,
                    state,
                    start_pos: BlockPos::new(0, 70, 0),
                    position: at,
                    previous: at,
                    velocity: Vec3::ZERO,
                    age: 10,
                    no_gravity: false,
                    portal: Default::default(),
                    drop_item: true,
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    touched_water: false,
                    damage,
                    saved: Some(Box::new(([0, 0, 0, 1], tag))),
                    size_answer: None,
                }
            };
            let heard = |game: &mut Game<'_>, f: FallingBlock| {
                game.world.set(0, 60, 0, stone).unwrap();
                game.world.set(0, 61, 0, air).unwrap();
                game.level_events.clear();
                game.finish_falling_block(Box::new(f), [0, 61, 0]);
                game.level_events
                    .iter()
                    .filter_map(|e| match e {
                        LevelEvent::LevelEvent { id, .. } => Some(*id),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            // Landed and placed: AnvilBlock.onLand.
            assert_eq!(heard(game, block(anvil, false, false)), [1031]);
            assert_eq!(heard(game, block(anvil, true, false)), Vec::<i32>::new());
            // Destroyed on the fall (cancelDrop): onBrokenAfterFall.
            assert_eq!(heard(game, block(anvil, false, true)), [1029]);
            assert_eq!(heard(game, block(anvil, true, true)), Vec::<i32>::new());
            // The stalactite can't survive where it lands: it breaks.
            assert_eq!(heard(game, block(dripstone, false, false)), [1045]);
            assert_eq!(
                heard(game, block(dripstone, true, false)),
                Vec::<i32>::new()
            );
        });
    }

    /// `FallingBlockEntity.tick`'s `isStuckInWater`: concrete powder falling
    /// into floating water (air below it) stops in the first water cell and
    /// sets into concrete, instead of falling through.
    #[test]
    #[ignore = "daily"]
    fn concrete_powder_stops_and_sets_in_the_first_water_it_falls_into() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            let registry = &game.pack.assets.registry;
            let water = registry.default_state("minecraft:water").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let powder = registry
                .default_state("minecraft:red_concrete_powder")
                .unwrap();
            let concrete = registry.default_state("minecraft:red_concrete").unwrap();
            game.world.set(0, 50, 0, stone).unwrap();
            game.world.set(0, 61, 0, water).unwrap();
            game.world.set(0, 62, 0, water).unwrap();
            let at = Vec3::new(0.5, 70.0, 0.5);
            game.falling.push(Box::new(FallingBlock {
                random: FallingBlock::initial_random().0,
                on_ground: false,
                support: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                join: Default::default(),
                id: 71,
                state: powder,
                start_pos: BlockPos::new(0, 70, 0),
                position: at,
                previous: at,
                velocity: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: Default::default(),
                saved: None,
                size_answer: None,
            }));
            let mut ticks = 0;
            while !game.falling.is_empty() {
                assert!(ticks < 200, "the powder never landed");
                game.tick_one_falling(0, &[]).unwrap();
                ticks += 1;
            }
            assert_eq!(
                game.world.block(0, 62, 0),
                concrete,
                "it sets in the top water cell"
            );
            assert_eq!(game.world.block(0, 61, 0), water, "the water below stays");
            assert!(game.dropped.is_empty(), "it does not break into an item");
        });
    }

    /// `FallingBlockEntity.tick`'s `moveVec > 1.0` clip: concrete powder
    /// faster than a block a tick sets in the first water source block its
    /// path crossed: the top of a deep pool, and a one-block water layer it
    /// passed through within the tick.
    #[test]
    #[ignore = "daily"]
    fn fast_concrete_powder_sets_in_the_first_water_source_it_crossed() {
        with_game(|game| {
            let registry = &game.pack.assets.registry;
            let water = registry.default_state("minecraft:water").unwrap();
            let air = registry.default_state("minecraft:air").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let powder = registry
                .default_state("minecraft:red_concrete_powder")
                .unwrap();
            let concrete = registry.default_state("minecraft:red_concrete").unwrap();
            for (id, pool, case) in [
                (72, 60..=62, "a deep pool"),
                (73, 62..=62, "one water layer over air"),
            ] {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let _ = game
                    .block_ticks
                    .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0));
                game.world.set(0, 50, 0, stone).unwrap();
                for y in pool.clone() {
                    game.world.set(0, y, 0, water).unwrap();
                }
                // Three blocks a tick down: from 64 it ends the tick at
                // 60.96, past the pool's top block.
                let at = Vec3::new(0.5, 64.0, 0.5);
                game.falling.push(Box::new(FallingBlock {
                    random: FallingBlock::initial_random().0,
                    on_ground: false,
                    support: Default::default(),
                    attachment_lifetime: Default::default(),
                    rotation: [0.0; 2],
                    join: Default::default(),
                    id,
                    state: powder,
                    start_pos: BlockPos::new(0, 64, 0),
                    position: at,
                    previous: at,
                    velocity: Vec3::new(0.0, -3.0, 0.0),
                    age: 0,
                    no_gravity: false,
                    portal: Default::default(),
                    drop_item: true,
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    touched_water: false,
                    damage: Default::default(),
                    saved: None,
                    size_answer: None,
                }));
                game.tick_one_falling(0, &[]).unwrap();
                assert!(
                    game.falling.is_empty(),
                    "{case}: it stops in its first tick"
                );
                assert_eq!(
                    game.world.block(0, 62, 0),
                    concrete,
                    "{case}: it sets in the top water block"
                );
                let below = if pool.start() < &62 { water } else { air };
                assert_eq!(
                    game.world.block(0, 61, 0),
                    below,
                    "{case}: the cell below is untouched"
                );
                assert_eq!(
                    game.world.block(0, 51, 0),
                    air,
                    "{case}: nothing lands on the floor"
                );
            }
        });
    }

    use horizon_client::{items::ItemStack, motion::PlayerMotion};
    use horizon_core::{equipment_slot::EquipmentSlot, geometry::Vec3};
    use mod_api::{
        ArmorHurtEvent, DamageItemEvent, Flow, Hooks, ItemPart, LevelRandomHost,
        LivingIncomingDamageEvent, Registrar, RegistrationContext, ServerHost,
    };
    use std::sync::{Arc, Mutex};

    const ANVIL: &str = "minecraft:falling_anvil";

    /// What the probe answers and what it heard of a hit.
    #[derive(Default)]
    struct Log {
        refuse_hit: bool,
        cancel_wear: bool,
        new_damage: Option<f32>,
        incoming: u32,
        /// `armor_hurt`: each call's slots and vanilla damage.
        armor: Vec<Vec<(EquipmentSlot, f32)>>,
        /// `damage_item` of the iron helmet: the points, and whether its host names the acting player.
        worn: Vec<(i32, bool)>,
    }
    #[derive(Clone)]
    struct Probe(Arc<Mutex<Log>>);
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let helmet = r.item_key("minecraft:iron_helmet");
            r.item_part(helmet, self.clone());
        }
        fn living_incoming_damage(
            &self,
            _: &mut dyn LevelRandomHost,
            _: &mut LivingIncomingDamageEvent<'_>,
        ) -> Flow {
            let mut log = self.0.lock().unwrap();
            log.incoming += 1;
            if log.refuse_hit {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
        fn armor_hurt(&self, _: &mut dyn ServerHost, event: &mut ArmorHurtEvent<'_>) -> Flow {
            let mut log = self.0.lock().unwrap();
            let call = event.entries.iter().map(|e| (e.slot, e.damage)).collect();
            log.armor.push(call);
            if let Some(new_damage) = log.new_damage {
                for entry in event.entries.iter_mut() {
                    entry.new_damage = new_damage;
                }
            }
            if log.cancel_wear {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    #[mod_api::horizon_part]
    impl ItemPart for Probe {
        fn damage_item(&self, host: &mut dyn ServerHost, event: &mut DamageItemEvent<'_>) -> Flow {
            let acting = host.players().acting_player().is_some();
            self.0.lock().unwrap().worn.push((event.amount, acting));
            Flow::Continue
        }
    }

    /// Runs `test` as a helmeted server player, with the probe's log.
    fn with_player(test: impl FnOnce(&mut Game<'_>, &Mutex<Log>)) {
        let log = Arc::new(Mutex::new(Log::default()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "probe",
            Box::new(Probe(log.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            crate::game::api_values::install_parts(&mods).unwrap();
            with_game(|game| {
                game.lan_acting_uuid = Some(123);
                game.lan_acting_entity = Some(20);
                game.lan_acting_name = Some("Steve".into());
                game.lan_acting_permission = Some(0);
                test(game, &log);
            })
        });
    }
    /// A new player in `helmet`, and a log with no answers: a hit of 8 wears 2 points.
    fn start(game: &mut Game<'_>, log: &Mutex<Log>, helmet: Option<ItemStack>) {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.armor[0] = helmet;
        game.apply_equipment();
        game.refresh_armor_protection();
        *log.lock().unwrap() = Log::default();
    }
    fn hit(game: &mut Game<'_>) {
        game.falling_hurt_player(
            241,
            Vec3::ZERO,
            horizon_client::falling_block::bounds(Vec3::ZERO),
            8.0,
            ANVIL,
        );
    }
    fn health(game: &Game<'_>) -> f32 {
        game.player.as_ref().unwrap().health.health()
    }
    fn iron_helmet() -> ItemStack {
        ItemStack::new("minecraft:iron_helmet", 1)
    }

    #[test]
    #[ignore = "daily"]
    fn a_canceled_wear_leaves_the_helmet_and_its_share_of_the_hit() {
        with_player(|game, log| {
            start(game, log, Some(iron_helmet()));
            log.lock().unwrap().cancel_wear = true;
            hit(game);
            assert_eq!(game.armor[0], Some(iron_helmet()));
            {
                let log = log.lock().unwrap();
                assert_eq!(
                    log.armor,
                    [
                        vec![(EquipmentSlot::Head, 2.0)],
                        vec![(EquipmentSlot::Head, 1.5)]
                    ]
                );
                assert!(log.worn.is_empty());
                assert_eq!(log.incoming, 1);
            }
            // 8 less the helmet's quarter is 6; 2 armor points leave 98.4% of it.
            assert!((health(game) - 14.096).abs() < 0.001, "{}", health(game));

            // Both equipment operations already ran; draining events cannot repeat them.
            let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
            game.wear_armor(&events);
            assert_eq!(log.lock().unwrap().armor.len(), 2);
            assert_eq!(game.armor[0], Some(iron_helmet()));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_answered_wear_runs_on_the_real_host_before_the_cooldown_refuses() {
        with_player(|game, log| {
            start(game, log, Some(iron_helmet()));
            log.lock().unwrap().new_damage = Some(7.0);
            hit(game);
            assert_eq!(game.armor[0].as_ref().unwrap().damage, 14);
            assert_eq!(log.lock().unwrap().worn, [(7, true), (7, true)]);
            let after_first = health(game);

            // The cooldown takes the same hit whole, after `hurtHelmet` has worn the piece.
            log.lock().unwrap().new_damage = None;
            hit(game);
            assert_eq!(game.armor[0].as_ref().unwrap().damage, 16);
            assert_eq!(health(game), after_first);
            assert_eq!(log.lock().unwrap().incoming, 2);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_helmet_the_hit_breaks_stops_protecting_in_that_hit() {
        with_player(|game, log| {
            let mut helmet = iron_helmet();
            helmet.damage = game.items().get(&helmet.item).unwrap().max_damage - 1;
            helmet.enchant("minecraft:protection", 4);
            start(game, log, Some(helmet));
            let status = &game.player.as_ref().unwrap().status;
            assert_eq!(status.protection(ANVIL), 4.0);
            hit(game);
            assert_eq!(game.armor[0], None);
            // The quarter stays: `hurtServer` takes it whatever the helmet became.
            assert_eq!(health(game), 14.0);
            assert_eq!(log.lock().unwrap().incoming, 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn no_helmet_or_a_refused_hit_fires_no_helmet_wear() {
        with_player(|game, log| {
            start(game, log, None);
            hit(game);
            assert!(log.lock().unwrap().armor.is_empty());
            assert_eq!(health(game), 12.0);

            start(game, log, Some(iron_helmet()));
            log.lock().unwrap().refuse_hit = true;
            hit(game);
            assert!(log.lock().unwrap().armor.is_empty());
            assert_eq!(game.armor[0], Some(iron_helmet()));
            assert_eq!(health(game), 20.0);
        });
    }
}

#[cfg(test)]
#[path = "falling_damage/helmet_tests.rs"]
mod helmet_tests;
