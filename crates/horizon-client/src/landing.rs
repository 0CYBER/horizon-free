//! Resident-world landing, registered block reactions and fall-damage requests.
//! Health, sound/particle playback and network delivery remain event consumers.
use crate::{
    Result,
    collisions::SceneCollisions,
    motion::{MotionEvent, MotionWorld},
};
use horizon_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::native_load_context::LoopContext;
use horizon_world::{
    block_entity_push::BlockPushWorld,
    block_landing::{
        BlockLandingRegistry, BlockLandingWorld, DamageSourceOwner, FallDefinition, LandingDamage,
        LandingDefinition, LandingEntityKind, LandingEvent, LandingSound,
    },
    entity_obstruction::EntityIdentity,
    fall_damage::FallDamageWorld,
    living_fall::{self, LivingFallWorld},
    living_landing::LivingLandingWorld,
    movement_properties::MovementProperties,
    registry::BlockStateId,
};
use std::{collections::BTreeMap, fs, path::Path};

/// Called on the server before a landing converts farmland to its base block.
#[inline(never)]
pub fn native_farmland_trample(
    context: &LoopContext,
    entity: u32,
    pos: [i32; 3],
    state: u32,
    distance: f64,
    cancel: &mut bool,
) {
    crate::native_client_hooks::farmland_trample(context, entity, pos, state, distance, cancel);
}

/// A living entity is about to handle a fall (`LivingFallEvent`). Mods may
/// change the distance and damage multiplier, or cancel fall handling.
#[inline(never)]
pub fn native_living_fall(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    distance: &mut f64,
    multiplier: &mut f32,
    cancel: &mut bool,
) {
    crate::native_client_hooks::living_fall(context, entity, kind, distance, multiplier, cancel);
}

pub fn load(root: &Path, properties: &MovementProperties<'_>) -> Result<BlockLandingRegistry> {
    let raw: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&fs::read(root.join("landing-definitions.json"))?)?;
    let mut definitions = BTreeMap::new();
    for (name, d) in raw {
        let float = |key: &str| -> Result<f32> {
            Ok(f32::from_bits(u32::from_str_radix(
                d[key].as_str().ok_or("missing landing float")?,
                16,
            )?))
        };
        let fall = match d["fall"].as_str().ok_or("missing landing family")? {
            "Block" => FallDefinition::Default,
            "HayBlock" => FallDefinition::Hay,
            "HoneyBlock" => FallDefinition::Honey {
                volume: float("volume")?,
                pitch: float("pitch")?,
            },
            "SlimeBlock" => FallDefinition::Slime,
            "PowderSnowBlock" => FallDefinition::PowderSnow,
            // IcicleBlock.fallOn is SpeleothemBlock.fallOnDamage too: an upward tip is a stalagmite.
            "PointedDripstoneBlock" | "IcicleBlock" => FallDefinition::PointedDripstone,
            "FarmlandBlock" => FallDefinition::Farmland {
                base_block: d["base"].as_str().ok_or("missing farmland base")?.into(),
            },
            "TurtleEggBlock" => FallDefinition::TurtleEgg,
            _ => return Err("unsupported landing family".into()),
        };
        definitions.insert(
            name,
            LandingDefinition {
                fall,
                shelf_mushroom_bounce: d["bounce"].as_bool().ok_or("missing bounce flag")?,
            },
        );
    }
    Ok(BlockLandingRegistry::new(properties, &definitions)?)
}
#[derive(Clone, Copy, Debug)]
pub enum SceneSound {
    Block(LandingSound),
    SmallFall,
    BigFall,
}
impl SceneSound {
    /// The sound event of `LivingEntity.getFallDamageSound` for a player, if
    /// this is one of the two fall sounds.
    pub fn player_fall_sound(self) -> Option<&'static str> {
        match self {
            Self::BigFall => Some("minecraft:entity.player.big_fall"),
            Self::SmallFall => Some("minecraft:entity.player.small_fall"),
            Self::Block(_) => None,
        }
    }
    /// The sound event a block plays where it is (`Level.playSound(null, pos,
    /// ..)`, which every player hears), if this is one: a turtle egg breaking
    /// (`TurtleEggBlock.decreaseEggs`), a shelf mushroom bouncing.
    pub fn block_sound(self) -> Option<&'static str> {
        match self {
            Self::Block(LandingSound::TurtleEggBreak) => Some("minecraft:entity.turtle.egg_break"),
            Self::Block(LandingSound::ShelfMushroomBounce) => {
                Some("minecraft:block.shelf_mushroom.bounce")
            }
            _ => None,
        }
    }
    /// `HoneyBlock.fallOn`: `entity.playSound` of the slide, and of the block's
    /// own fall sound when the landing still hurts. A player's `playSound`
    /// skips that player; their client plays the same event itself.
    pub fn honey_landing_sound(self) -> Option<&'static str> {
        match self {
            Self::Block(LandingSound::HoneySlide) => Some("minecraft:block.honey_block.slide"),
            Self::Block(LandingSound::HoneyFall) => Some("minecraft:block.honey_block.fall"),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::SmallFall => "small",
            Self::BigFall => "big",
            Self::Block(v) => match v {
                LandingSound::HoneySlide => "honey-slide",
                LandingSound::HoneyFall => "honey-fall",
                LandingSound::TurtleEggBreak => "egg-break",
                LandingSound::ShelfMushroomBounce => "mushroom",
            },
        }
    }
}
/// `HoneyBlock.showParticles`: a slide (entity event 53) sheds 5 honey-block
/// crumbs, a landing (entity event 54) sheds 10.
pub fn honey_particle_count(event: i8) -> Option<u32> {
    match event {
        53 => Some(5),
        54 => Some(10),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FallEvent {
    Particles {
        state: BlockStateId,
        position: Vec3,
        count: i32,
        speed: f64,
    },
    HitGround {
        position: Vec3,
        state: BlockStateId,
    },
    Statistic(i32),
    /// `BrittleIceBlock.stepOn` by the server's player: the level cracks the
    /// ice at `position`.
    BrittleIceStep {
        position: BlockPos,
    },
    /// `Player.causeFallDamage` returned early for a player who may fly: the
    /// fall's distance and damage multiplier (`PlayerFlyableFallEvent`).
    FlyableFall {
        distance: f64,
        multiplier: f32,
    },
    Damage {
        source: LandingDamage,
        amount: f32,
    },
    Sound {
        sound: SceneSound,
        position: Option<BlockPos>,
        volume: f32,
        pitch: f32,
    },
    BlockFallSound {
        position: BlockPos,
        state: BlockStateId,
    },
    Broadcast(u8),
    Write {
        position: BlockPos,
        /// The block it replaced, so a mod that cancels the change
        /// (`native_entity_change_block_pre`) can have it put back.
        from: BlockStateId,
        state: BlockStateId,
        flags: u32,
    },
    Destroy {
        position: BlockPos,
        drops: bool,
        /// The block it destroyed, for `Level.destroyBlock`'s level event 2001.
        state: BlockStateId,
    },
    BlockEvent {
        kind: LandingEvent,
        position: BlockPos,
        state: BlockStateId,
        with_entity: bool,
    },
    LevelEvent {
        event: i32,
        position: BlockPos,
        data: i32,
    },
}
impl FallEvent {
    /// Exact-bit diagnostic representation shared by the headless scene probe.
    pub fn trace(self) -> String {
        fn p(v: BlockPos) -> String {
            format!("{},{},{}", v.x, v.y, v.z)
        }
        fn v(v: Vec3) -> String {
            format!(
                "{:016x},{:016x},{:016x}",
                v.x.to_bits(),
                v.y.to_bits(),
                v.z.to_bits()
            )
        }
        match self {
            Self::Particles {
                state,
                position,
                count,
                speed,
            } => format!(
                "particles {} {} {} {:016x}",
                state.0,
                v(position),
                count,
                speed.to_bits()
            ),
            Self::HitGround { position, state } => format!("hit {} {}", v(position), state.0),
            Self::Statistic(n) => format!("stat {n}"),
            Self::BrittleIceStep { position } => format!("brittle ice step {position:?}"),
            Self::FlyableFall {
                distance,
                multiplier,
            } => format!(
                "flyable {:016x} {:08x}",
                distance.to_bits(),
                multiplier.to_bits()
            ),
            Self::Damage { source, amount } => format!(
                "damage {} {:08x}",
                if source == LandingDamage::Fall {
                    "fall"
                } else {
                    "stalagmite"
                },
                amount.to_bits()
            ),
            Self::Sound {
                sound,
                position,
                volume,
                pitch,
            } => format!(
                "sound {} {} {:08x} {:08x}",
                sound.name(),
                position.map_or_else(|| "entity".into(), p),
                volume.to_bits(),
                pitch.to_bits()
            ),
            Self::BlockFallSound { .. } => "block-fall-sound".into(),
            Self::Broadcast(event) => format!("broadcast {event}"),
            Self::Write {
                position,
                state,
                flags,
                ..
            } => format!("write {} {} {}", p(position), state.0, flags),
            Self::Destroy {
                position, drops, ..
            } => format!("destroy {} {}", p(position), drops),
            Self::BlockEvent {
                kind,
                position,
                state,
                with_entity,
            } => format!(
                "event {} {} {} {}",
                if kind == LandingEvent::BlockChange {
                    "change"
                } else {
                    "destroy"
                },
                p(position),
                state.0,
                with_entity
            ),
            Self::LevelEvent {
                event,
                position,
                data,
            } => format!("level-event {} {} {}", event, p(position), data),
        }
    }
}
impl MotionWorld<'_, '_, '_> {
    fn mod_block_fall(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        distance: f64,
        damage: f32,
    ) -> f32 {
        crate::block_contact::fall(
            &mut crate::health::DamageLevel::of(
                &mut *self.scene,
                &self.assets.registry,
                self.tag_items,
                self.block_registries,
                self.damage_hooks,
            ),
            crate::block_contact::Contact {
                entity: self.player.entity_id,
                kind: "minecraft:player",
                state,
                position,
            },
            distance,
            damage,
        )
    }
    fn fall_event(&mut self, event: FallEvent) {
        self.player.events.push(MotionEvent::Fall(event));
    }
    fn player_fall_damage(
        &mut self,
        distance: f64,
        multiplier: f32,
        source: LandingDamage,
        sound_contact: Option<(BlockStateId, BlockPos, f64)>,
    ) -> Result<bool> {
        let contact =
            sound_contact.filter(|(state, _, _)| crate::block_contact::fall_listens(*state));
        // Player.causeFallDamage exempts players with the mayfly ability,
        // including creative players who are currently walking.
        if self.player.may_fly {
            if let Some((state, position, original_distance)) = contact {
                self.mod_block_fall(state, position, original_distance, 0.0);
            }
            // Only for mods' `player_flyable_fall`: without them the landing
            // stays as vanilla traces it.
            if !self.player.replaying && crate::native_client_hooks::has_mods() {
                self.fall_event(FallEvent::FlyableFall {
                    distance,
                    multiplier,
                });
            }
            return Ok(false);
        }
        // Record centimeters before delegating to LivingEntity.
        if distance >= 2.0 || distance.is_nan() {
            let scaled = distance * 100.0;
            let floor = scaled.floor();
            let rounded = (if scaled - floor >= 0.5 {
                floor + 1.0
            } else {
                floor
            }) as i64;
            self.fall_event(FallEvent::Statistic(rounded as i32));
        }
        let mut distance = distance;
        let mut multiplier = multiplier;
        let mut cancel = false;
        if !self.player.replaying {
            native_living_fall(
                self.loop_context,
                self.player.entity_id as u32,
                "minecraft:player",
                &mut distance,
                &mut multiplier,
                &mut cancel,
            );
        }
        // A canceled fall still lands on the block (`Block.fallOn`).
        if cancel {
            if let Some((state, position, original_distance)) = contact {
                self.mod_block_fall(state, position, original_distance, 0.0);
            }
            return Ok(false);
        }
        living_fall::cause_living_fall_damage(
            &mut FallCall {
                world: self,
                source,
                contact,
                sound_contact,
            },
            distance,
            multiplier,
        )
    }
    /// `Entity.propagateFallToPassengers`: the call on this player, whose
    /// vehicle fell `distance` blocks at `multiplier`, so the player takes
    /// `Player.causeFallDamage` of it.
    pub fn cause_mount_fall(
        &mut self,
        distance: f64,
        multiplier: f32,
        source: LandingDamage,
    ) -> Result<bool> {
        BlockLandingWorld::cause_fall_damage(self, distance, multiplier, source)
    }
}
impl FallDamageWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type State = BlockStateId;
    fn fall_distance_multiplier(&mut self) -> Result<f32> {
        // `EntityFluidInteraction.getFallDistanceMultiplier`: water zeroes
        // the fall, also when this tick's moves only touched it, lava halves
        // it, a mod's fluid scales it as it declares, anything else's terrain leaves it.
        let fluids = &self.player.fluids;
        let touched = fluids.interaction.fall_distance_multiplier() == 0.0;
        Ok(if fluids.was_touching_water || touched {
            0.0
        } else {
            let lava: f32 = if self.player.is_in_lava() { 0.5 } else { 1.0 };
            self.player
                .mod_fluid()
                .map_or(lava, |m| lava.min(m.fall_distance_modifier))
        })
    }
    fn fall_distance(&self) -> f64 {
        self.player.fall_distance
    }
    fn set_fall_distance(&mut self, value: f64) {
        self.player.fall_distance = value;
    }
    fn fall_on(&mut self, state: BlockStateId, position: BlockPos, distance: f64) -> Result<()> {
        let previous = self.player.block_landing.take();
        let listens = crate::block_contact::fall_listens(state);
        // Keep the contact even without a mod: the landing can clear this block
        // before LivingEntity asks for the block's fall sound.
        self.player.block_landing = Some((state, position, distance));
        // Keep template landing rules (hay, honey, slime, etc.) in control.
        let result = self
            .resources
            .landing
            .fall_on(self, state, position, LandingEntityKind::Player, distance)
            .map_err(|e| e.to_string().into());
        let pending = self.player.block_landing.take();
        self.player.block_landing = previous;
        if result.is_ok()
            && listens
            && let Some((state, position, distance)) = pending
        {
            // Some landing rules never call causeFallDamage.
            self.mod_block_fall(state, position, distance, 0.0);
        }
        result
    }

    fn position(&self) -> Vec3 {
        self.player.position
    }
    fn supporting_block(&self) -> Option<BlockPos> {
        self.player.ground.supporting_block
    }
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId> {
        Ok(self.scene.block(p.x, p.y, p.z))
    }
    fn hit_ground(&mut self, position: Vec3, state: BlockStateId) -> Result<()> {
        self.fall_event(FallEvent::HitGround { position, state });
        Ok(())
    }
    fn reset_fall_distance(&mut self) -> Result<()> {
        self.player.fall_distance = 0.0;
        Ok(())
    }
}
impl LivingLandingWorld for MotionWorld<'_, '_, '_> {
    fn is_server_level(&self) -> bool {
        true
    }
    fn on_changed_block(&mut self, _: BlockPos) -> Result<()> {
        Ok(())
    } // empty equipment
    fn safe_fall_distance(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:safe_fall_distance")
    }
    fn state_is_air(&mut self, state: BlockStateId) -> Result<bool> {
        Ok(self.scene.is_air(state))
    }
    fn block_position(&mut self) -> Result<BlockPos> {
        Ok(BlockPos::containing(self.player.position))
    }
    fn landing_particles(
        &mut self,
        state: BlockStateId,
        position: Vec3,
        count: i32,
        speed: f64,
    ) -> Result<()> {
        self.fall_event(FallEvent::Particles {
            state,
            position,
            count,
            speed,
        });
        Ok(())
    }
    fn clear_last_climbable_position(&mut self) {
        self.player.last_climbable = None;
    }
}
impl BlockPushWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn collision_shape(&mut self, state: BlockStateId, p: BlockPos) -> Result<VoxelShape> {
        let mut world = SceneCollisions {
            world: self.scene,
            binding: self.collision_binding,
            subject: None,
        };
        self.collision_binding
            .collision_shape(&mut world, state, [p.x, p.y, p.z])
            .map_err(|e| e.to_string().into())
    }
    fn entities(&mut self, bounds: Aabb) -> Result<Vec<EntityIdentity>> {
        Ok(if bounds.intersects(self.player.bounds()) {
            vec![EntityIdentity(0)]
        } else {
            vec![]
        })
    }
    fn entity_bounds(&self, _: EntityIdentity) -> Aabb {
        self.player.bounds()
    }
    fn teleport_relative(&mut self, _: EntityIdentity, movement: Vec3) -> Result<()> {
        self.player.position = Vec3::new(
            self.player.position.x + movement.x,
            self.player.position.y + movement.y,
            self.player.position.z + movement.z,
        );
        Ok(())
    }
}
impl BlockLandingWorld for MotionWorld<'_, '_, '_> {
    type DamageSource = LandingDamage;
    type Sound = SceneSound;
    fn is_server_level(&self) -> bool {
        // A remote client's world is a client level: it never tramples,
        // the server's block change and teleport do it (FarmlandBlock.fallOn
        // and TurtleEggBlock.fallOn check `level instanceof ServerLevel`).
        !self.player.client_side
    }
    fn is_client_side(&mut self) -> Result<bool> {
        Ok(self.player.client_side)
    }
    fn random_float(&mut self) -> Result<f32> {
        Ok(self.scene.random.next_float())
    }
    fn random_int(&mut self, bound: i32) -> Result<i32> {
        Ok(self.scene.random.next_int_bound(bound)?)
    }
    fn under_spawn_protection(&mut self, position: BlockPos) -> Result<bool> {
        // `FarmlandBlock.fallOn` and `TurtleEggBlock.canDestroyEgg` ask it
        // only for a player: this body is held back exactly inside the
        // spawn square the game set for its turn (an operator, the
        // integrated server's own player and a client carry none, the
        // first two as `DedicatedServer.isUnderSpawnProtection` exempts
        // ops and never applies off a dedicated server).
        Ok(self
            .player
            .spawn_protection
            .is_some_and(|protection| protection.contains(position)))
    }
    fn mob_griefing(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn entity_dimensions(&self) -> (f32, f32) {
        (self.player.dimensions.width, self.player.dimensions.height)
    }
    fn cancel_farmland_trample(
        &mut self,
        position: BlockPos,
        state: BlockStateId,
        distance: f64,
    ) -> bool {
        let mut cancel = false;
        native_farmland_trample(
            self.loop_context,
            self.player.entity_id as u32,
            [position.x, position.y, position.z],
            state.0,
            distance,
            &mut cancel,
        );
        cancel
    }
    fn template_suppressed(&self, state: BlockStateId) -> bool {
        crate::block_contact::template_suppressed(&self.assets.registry, state)
    }
    fn suppressing_bounce(&mut self) -> Result<bool> {
        Ok(self.player.shift_key_down)
    }
    fn damage_source(
        &mut self,
        _: DamageSourceOwner,
        kind: LandingDamage,
    ) -> Result<LandingDamage> {
        Ok(kind)
    }
    fn cause_fall_damage(
        &mut self,
        distance: f64,
        multiplier: f32,
        source: LandingDamage,
    ) -> Result<bool> {
        let contact = self.player.block_landing.take();
        self.player_fall_damage(distance, multiplier, source, contact)
    }
    fn known_sound(&self, s: LandingSound) -> SceneSound {
        SceneSound::Block(s)
    }
    fn living_fall_sound(&mut self, big: bool) -> Result<SceneSound> {
        Ok(if big {
            SceneSound::BigFall
        } else {
            SceneSound::SmallFall
        })
    }
    fn entity_sound(&mut self, sound: SceneSound, volume: f32, pitch: f32) -> Result<()> {
        self.fall_event(FallEvent::Sound {
            sound,
            position: None,
            volume,
            pitch,
        });
        Ok(())
    }
    fn block_sound(
        &mut self,
        position: BlockPos,
        sound: SceneSound,
        volume: f32,
        pitch: f32,
    ) -> Result<()> {
        self.fall_event(FallEvent::Sound {
            sound,
            position: Some(position),
            volume,
            pitch,
        });
        Ok(())
    }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<()> {
        self.fall_event(FallEvent::Broadcast(event));
        Ok(())
    }
    fn destroy_block(&mut self, position: BlockPos, drops: bool) -> Result<bool> {
        let air = self
            .assets
            .registry
            .default_state("minecraft:air")
            .ok_or("missing air")?;
        let state = self.scene.block(position.x, position.y, position.z);
        self.scene.set(position.x, position.y, position.z, air)?;
        self.fall_event(FallEvent::Destroy {
            position,
            drops,
            state,
        });
        Ok(true)
    }
    fn set_block(&mut self, position: BlockPos, state: BlockStateId, flags: u32) -> Result<bool> {
        let from = self.scene.block(position.x, position.y, position.z);
        self.scene.set(position.x, position.y, position.z, state)?;
        self.fall_event(FallEvent::Write {
            position,
            from,
            state,
            flags,
        });
        Ok(true)
    }
    fn block_event(
        &mut self,
        kind: LandingEvent,
        position: BlockPos,
        state: BlockStateId,
        with_entity: bool,
    ) -> Result<()> {
        self.fall_event(FallEvent::BlockEvent {
            kind,
            position,
            state,
            with_entity,
        });
        Ok(())
    }
    fn level_event(&mut self, event: i32, position: BlockPos, data: i32) -> Result<()> {
        self.fall_event(FallEvent::LevelEvent {
            event,
            position,
            data,
        });
        Ok(())
    }
}
struct FallCall<'a, 'p, 'w, 'r> {
    world: &'a mut MotionWorld<'p, 'w, 'r>,
    source: LandingDamage,
    contact: Option<(BlockStateId, BlockPos, f64)>,
    sound_contact: Option<(BlockStateId, BlockPos, f64)>,
}
fn block_fall_sound_state(
    current: BlockStateId,
    is_air: impl Fn(BlockStateId) -> bool,
    position: BlockPos,
    contact: Option<(BlockStateId, BlockPos, f64)>,
) -> Option<BlockStateId> {
    if !is_air(current) {
        return Some(current);
    }
    if let Some((contact_state, contact_pos, _)) = contact
        && contact_pos == position
        && !is_air(contact_state)
    {
        return Some(contact_state);
    }
    None
}
impl LivingFallWorld for FallCall<'_, '_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type Sound = SceneSound;
    fn impact_position(&self) -> Option<Vec3> {
        self.world.player.impulse.impact_position
    }
    fn y(&self) -> f64 {
        self.world.player.position.y
    }
    fn reset_impulse(&mut self) -> Result<()> {
        self.world.player.impulse.reset();
        Ok(())
    }
    fn try_reset_impulse(&mut self) -> Result<()> {
        self.world.player.impulse.try_reset();
        Ok(())
    }
    fn immune_to_fall_damage(&mut self) -> Result<bool> {
        Ok(false)
    } // player type
    fn propagate_fall_to_passengers(&mut self, _: f64, _: f32) -> Result<()> {
        Ok(())
    } // no passengers
    fn safe_fall_distance(&mut self) -> Result<f64> {
        self.world.player.attribute("minecraft:safe_fall_distance")
    }
    fn fall_damage_multiplier(&mut self) -> Result<f64> {
        self.world
            .player
            .attribute("minecraft:fall_damage_multiplier")
    }
    fn modify_fall_damage(&mut self, _distance: f64, damage: f32) -> Result<f32> {
        Ok(self.contact.map_or(damage, |(state, position, distance)| {
            self.world.mod_block_fall(state, position, distance, damage)
        }))
    }
    fn fall_sound(&mut self, big: bool) -> Result<SceneSound> {
        self.world.living_fall_sound(big)
    }
    fn play_fall_sound(&mut self, sound: SceneSound) -> Result<()> {
        self.world.entity_sound(sound, 1.0, 1.0)
    }
    /// `LivingEntity.playBlockFallSound`. The server keeps no Silent flag for a player,
    /// so its `isSilent()` return is the landing client's (`remote::fall_sound`).
    fn play_block_fall_sound(&mut self) -> Result<()> {
        let p = self.world.player.position;
        let position = BlockPos::containing(Vec3::new(p.x, p.y - 0.20000000298023224, p.z));
        let current = self.world.scene.block(position.x, position.y, position.z);
        if let Some(state) = block_fall_sound_state(
            current,
            |s| self.world.scene.is_air(s),
            position,
            self.sound_contact,
        ) {
            self.world
                .fall_event(FallEvent::BlockFallSound { position, state });
        }
        Ok(())
    }
    fn hurt(&mut self, amount: f32) -> Result<()> {
        self.world.fall_event(FallEvent::Damage {
            source: self.source,
            amount,
        });
        let resources = self.world.health;
        let rules = self.world.scene.health_rules;
        self.world.player.hurt(
            &mut crate::health::DamageLevel::of(
                self.world.scene,
                &self.world.assets.registry,
                self.world.tag_items,
                self.world.block_registries,
                self.world.damage_hooks,
            ),
            resources,
            rules,
            resources.landing_source(self.source),
            amount,
        )?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Both landing sources use the world's frozen definitions and current
    /// damage tags, including a tag-only reload with no pack definitions left.
    #[test]
    #[ignore = "daily"]
    fn datapack_damage_landing_uses_world_armor_tags_and_exhaustion() {
        use crate::{assets::Assets, motion::MotionResources, world::World};
        use horizon_world::loot::PackOverlay;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let assets = Assets::load(&root).unwrap();
        let render = assets
            .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                root.to_path_buf(),
            ))
            .unwrap();
        let collision = crate::collisions::load(&root, &assets.registry).unwrap();
        let resources = MotionResources::load(&root, &assets).unwrap();
        let files = vec![
            (
                "damage_type/minecraft:fall".into(),
                vec![br#"{"message_id":"fall","scaling":"never","exhaustion":0.75}"#.to_vec()],
            ),
            (
                "damage_type/minecraft:stalagmite".into(),
                vec![br#"{"message_id":"stalagmite","scaling":"never","exhaustion":0.5}"#.to_vec()],
            ),
            (
                "tags/minecraft:damage_type/bypasses_armor".into(),
                vec![br#"{"replace":true,"values":[]}"#.to_vec()],
            ),
        ];
        let open = resources
            .health
            .with_packs(&root, &PackOverlay::new(&files), false)
            .unwrap();
        let reloaded = open.with_packs(&root, &PackOverlay::NONE, true).unwrap();
        let mut scene = World::test_scene(&assets, &render, 1).unwrap();
        for (source, exhaustion, name) in [
            (LandingDamage::Fall, 0.75, "minecraft:fall"),
            (LandingDamage::Stalagmite, 0.5, "minecraft:stalagmite"),
        ] {
            for (health, bypass) in [(&resources.health, true), (&open, false), (&reloaded, true)] {
                let mut player = crate::motion::PlayerMotion::new(&resources, Vec3::ZERO).unwrap();
                let key = player.attributes.key("minecraft:armor").unwrap();
                let armor = player.attributes.get_instance(Some(key)).unwrap().unwrap();
                player
                    .attributes
                    .edit(&armor, |a, o| a.set_base_value(20.0, o))
                    .unwrap();
                BlockLandingWorld::cause_fall_damage(
                    &mut MotionWorld {
                        entities: &[],
                        player: &mut player,
                        scene: &mut scene,
                        assets: &assets,
                        collision_binding: &collision,
                        resources: &resources,
                        health,
                        tag_items: None,
                        block_registries: None,
                        loop_context: crate::test_resources::server_loop_context(),
                        damage_hooks: &crate::health::DamageHooks::NONE,
                    },
                    7.0,
                    1.0,
                    source,
                )
                .unwrap();
                if bypass {
                    assert_eq!(player.health.health(), 16.0, "{name}");
                } else {
                    assert!(
                        player.health.health() > 16.0 && player.health.health() < 20.0,
                        "{name}"
                    );
                }
                assert_eq!(player.hurt_log.last().unwrap().source, name);
                let expected = if std::ptr::eq(health, &resources.health) {
                    0.0
                } else {
                    exhaustion
                };
                assert_eq!(player.health.food.exhaustion, expected, "{name}");
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn breaking_a_turtle_egg_on_landing_keeps_its_fall_sound_without_mods() {
        use crate::{assets::Assets, motion::MotionResources, world::World};
        use horizon_core::random::{LegacyRandom, LevelRandom};
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let assets = Assets::load(&root).unwrap();
        let render = assets
            .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                root.to_path_buf(),
            ))
            .unwrap();
        let collision = crate::collisions::load(&root, &assets.registry).unwrap();
        let resources = MotionResources::load(&root, &assets).unwrap();
        let mut scene = World::test_scene(&assets, &render, 1).unwrap();
        let egg = assets
            .registry
            .default_state("minecraft:turtle_egg")
            .unwrap();
        let air = assets.registry.default_state("minecraft:air").unwrap();
        assert!(!crate::block_contact::fall_listens(egg));
        let pos = BlockPos::new(4, 64, 4);
        scene.set(pos.x, pos.y, pos.z, egg).unwrap();
        // Pin the first landing draw to the break branch.
        let seed = (0..64)
            .find(|&seed| {
                LevelRandom::for_level(LegacyRandom::new(seed))
                    .next_int_bound(3)
                    .unwrap()
                    == 0
            })
            .unwrap();
        scene.random = LevelRandom::for_level(LegacyRandom::new(seed));
        let mut player =
            crate::motion::PlayerMotion::new(&resources, Vec3::new(4.5, 64.5, 4.5)).unwrap();
        FallDamageWorld::fall_on(
            &mut MotionWorld {
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                assets: &assets,
                collision_binding: &collision,
                resources: &resources,
                health: &resources.health,
                tag_items: None,
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
            },
            egg,
            pos,
            7.0,
        )
        .unwrap();
        assert_eq!(scene.block(pos.x, pos.y, pos.z), air);
        assert!(player.block_landing.is_none());
        assert!(player.events.iter().any(|event| matches!(
            event,
            MotionEvent::Fall(FallEvent::BlockFallSound { position, state })
                if *position == pos && *state == egg
        )));
    }

    /// `DedicatedServer.isUnderSpawnProtection`: the square of `radius`
    /// blocks around the world spawn, y aside, edge included; no radius
    /// protects nothing.
    #[test]
    fn spawn_protection_square_is_the_spawn_radius_in_x_and_z() {
        let protection = crate::motion::SpawnProtection {
            spawn: [8, 200, 8],
            radius: 16,
        };
        assert!(protection.contains(BlockPos::new(8, 0, 8)), "centre, any y");
        assert!(
            protection.contains(BlockPos::new(24, 200, 8)),
            "the +x edge"
        );
        assert!(
            protection.contains(BlockPos::new(8, 200, -8)),
            "the -z edge"
        );
        assert!(!protection.contains(BlockPos::new(25, 200, 8)), "past +x");
        assert!(!protection.contains(BlockPos::new(8, 200, 25)), "past +z");
        assert!(
            !crate::motion::SpawnProtection {
                spawn: [0, 64, 0],
                radius: 0
            }
            .contains(BlockPos::new(0, 64, 0)),
            "a radius of 0 protects nothing"
        );
    }

    #[test]
    fn fall_sounds_map_to_player_events() {
        assert_eq!(
            SceneSound::BigFall.player_fall_sound(),
            Some("minecraft:entity.player.big_fall")
        );
        assert_eq!(
            SceneSound::SmallFall.player_fall_sound(),
            Some("minecraft:entity.player.small_fall")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::HoneyFall).player_fall_sound(),
            None
        );
    }

    #[test]
    fn block_fall_sound_uses_cleared_landing_contact_state() {
        let air = BlockStateId(0);
        let egg = BlockStateId(7);
        let stone = BlockStateId(1);
        let pos = BlockPos::new(1, 64, 2);
        let other = BlockPos::new(1, 63, 2);
        let is_air = |s: BlockStateId| s == air;

        assert_eq!(
            block_fall_sound_state(stone, is_air, pos, Some((egg, pos, 5.0))),
            Some(stone)
        );
        assert_eq!(
            block_fall_sound_state(air, is_air, pos, Some((egg, pos, 5.0))),
            Some(egg)
        );
        assert_eq!(
            block_fall_sound_state(air, is_air, pos, Some((egg, other, 5.0))),
            None
        );
        assert_eq!(block_fall_sound_state(air, is_air, pos, None), None);
    }

    /// The sounds a block plays where it is; the honey block's are the
    /// entity's own (`Entity.playSound`) and the fall sounds the player's.
    #[test]
    fn block_sounds_map_to_block_events() {
        assert_eq!(
            SceneSound::Block(LandingSound::TurtleEggBreak).block_sound(),
            Some("minecraft:entity.turtle.egg_break")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::ShelfMushroomBounce).block_sound(),
            Some("minecraft:block.shelf_mushroom.bounce")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::HoneySlide).block_sound(),
            None
        );
        assert_eq!(SceneSound::BigFall.block_sound(), None);
    }

    /// `HoneyBlock.fallOn` plays the slide, then the block's fall sound when
    /// the landing hurts. `showSlideParticles` is entity event 53 (5 crumbs);
    /// `showJumpParticles` is entity event 54 (10).
    #[test]
    fn a_honey_landing_names_its_sounds_and_particle_counts() {
        assert_eq!(
            SceneSound::Block(LandingSound::HoneySlide).honey_landing_sound(),
            Some("minecraft:block.honey_block.slide")
        );
        assert_eq!(
            SceneSound::Block(LandingSound::HoneyFall).honey_landing_sound(),
            Some("minecraft:block.honey_block.fall")
        );
        assert_eq!(SceneSound::SmallFall.honey_landing_sound(), None);
        assert_eq!(honey_particle_count(53), Some(5));
        assert_eq!(honey_particle_count(54), Some(10));
        assert_eq!(honey_particle_count(46), None);
    }
}
