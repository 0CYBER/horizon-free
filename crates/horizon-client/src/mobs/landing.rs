//! PURPOSE: a mob landing on a block runs that block's registered `Block.fallOn` rule (hay, honey, slime, powder snow, bed, stalagmite, farmland, turtle egg), as the player already does in landing.rs.
//! WHY: mobs used to take the whole fall whatever block they landed on (a pig falling 8 blocks onto powder snow lost 6 health; vanilla loses none).
//! REFS: Block.fallOn and its overrides (HayBlock, HoneyBlock, SlimeBlock, PowderSnowBlock, BedBlock, PointedDripstoneBlock, FarmlandBlock, TurtleEggBlock); crate::landing (the player's adapter); horizon_world::block_landing.
//! LOGS: none; the block writes and sounds go out as MobEvents.
//! READS-BY: mobs::living::Mob::fall_on_block.
//! ENDS-WHEN: the landing registry covers a mob's whole fall and this adapter is merged into crate::landing.
use super::{DamageKind, Mob, MobEvent, MobWorld};
use crate::collisions::SceneCollisions;
use crate::health::DamageLevel;
use horizon_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::{
    block_entity_push::BlockPushWorld,
    block_landing::{
        BlockLandingWorld, DamageSourceOwner, LandingDamage, LandingEvent, LandingSound,
    },
    entity_obstruction::EntityIdentity,
    registry::BlockStateId,
};

/// A mob mid-landing: the block under it is at `pos`, the fall was `distance`.
pub(super) struct MobLanding<'a, 'w, 'l> {
    pub mob: &'a mut Mob,
    pub w: &'a MobWorld<'w>,
    pub level: &'a mut DamageLevel<'l>,
    pub events: &'a mut Vec<MobEvent>,
    pub pos: [i32; 3],
}
impl MobLanding<'_, '_, '_> {
    fn at(&self) -> [f64; 3] {
        let p = self.mob.position;
        [p.x, p.y, p.z]
    }
}
impl BlockPushWorld for MobLanding<'_, '_, '_> {
    type Error = String;
    fn collision_shape(&mut self, state: BlockStateId, p: BlockPos) -> Result<VoxelShape, String> {
        let mut scene = SceneCollisions {
            world: self.w.world,
            binding: self.w.collision,
            subject: None,
        };
        self.w
            .collision
            .collision_shape(&mut scene, state, [p.x, p.y, p.z])
            .map_err(|e| e.to_string())
    }
    // Only the landing mob is lifted off a block that grows under it.
    fn entities(&mut self, bounds: Aabb) -> Result<Vec<EntityIdentity>, String> {
        Ok(if bounds.intersects(self.mob.bounds()) {
            vec![EntityIdentity(0)]
        } else {
            vec![]
        })
    }
    fn entity_bounds(&self, _: EntityIdentity) -> Aabb {
        self.mob.bounds()
    }
    fn teleport_relative(&mut self, _: EntityIdentity, m: Vec3) -> Result<(), String> {
        // The lift is a position update of its own after the walk: the walk's destination is
        // kept first, so a section crossing the walk made is told before the lift's.
        let walked = self.mob.position;
        super::living::teleports::set_pos(self.mob, walked);
        super::living::teleports::set_pos(
            self.mob,
            Vec3::new(walked.x + m.x, walked.y + m.y, walked.z + m.z),
        );
        Ok(())
    }
}
impl BlockLandingWorld for MobLanding<'_, '_, '_> {
    type DamageSource = DamageKind;
    /// The sound event, or none for a sound a mob's landing never makes.
    type Sound = Option<&'static str>;
    fn is_server_level(&self) -> bool {
        true
    }
    fn is_client_side(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    // `FarmlandBlock.fallOn` and `TurtleEggBlock.destroyEgg`/`decreaseEggs`
    // roll from the level's random (`level.getRandom()`), not the landing
    // entity's own: the `DamageLevel` threaded through `do_move` to
    // `fall_on_block` carries it, as the player's adapter already draws it.
    fn random_float(&mut self) -> Result<f32, String> {
        Ok(self.level.random().next_float())
    }
    fn random_int(&mut self, bound: i32) -> Result<i32, String> {
        self.level
            .random()
            .next_int_bound(bound)
            .map_err(|e| e.to_string())
    }
    // Spawn protection holds back only a player (`block_landing` asks
    // this only for the player kind, and a mob's landing is gated on
    // mob griefing instead): a mob is never held back by it.
    fn under_spawn_protection(&mut self, _: BlockPos) -> Result<bool, String> {
        Ok(false)
    }
    fn mob_griefing(&mut self) -> Result<bool, String> {
        Ok(self.w.can_grief(self.mob.id))
    }
    fn entity_dimensions(&self) -> (f32, f32) {
        (self.mob.width(), self.mob.height())
    }
    fn cancel_farmland_trample(
        &mut self,
        position: BlockPos,
        state: BlockStateId,
        distance: f64,
    ) -> bool {
        let mut cancel = false;
        crate::landing::native_farmland_trample(
            self.w.loop_context,
            self.mob.id,
            [position.x, position.y, position.z],
            state.0,
            distance,
            &mut cancel,
        );
        cancel
    }
    /// Only a server loop's switch counts: a client replays its server.
    fn template_suppressed(&self, state: BlockStateId) -> bool {
        self.w.loop_context.side() != horizon_world::native_load_context::LoopSide::Client
            && crate::block_contact::template_suppressed(self.w.registry, state)
    }
    // A mob never sneaks, so nothing suppresses a slime block's bounce.
    fn suppressing_bounce(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn damage_source(
        &mut self,
        _: DamageSourceOwner,
        kind: LandingDamage,
    ) -> Result<DamageKind, String> {
        Ok(match kind {
            LandingDamage::Fall => DamageKind::Fall,
            LandingDamage::Stalagmite => DamageKind::Stalagmite,
        })
    }
    fn cause_fall_damage(
        &mut self,
        distance: f64,
        multiplier: f32,
        source: DamageKind,
    ) -> Result<bool, String> {
        let contact = Some((self.w, self.pos));
        Ok(self.mob.cause_fall_damage_at(
            self.w.loop_context,
            self.level,
            distance,
            multiplier,
            self.events,
            contact,
            source,
        ))
    }
    fn known_sound(&self, sound: LandingSound) -> Option<&'static str> {
        match sound {
            LandingSound::HoneySlide => Some("block.honey_block.slide"),
            LandingSound::HoneyFall => Some("block.honey_block.fall"),
            LandingSound::TurtleEggBreak => Some("entity.turtle.egg_break"),
            LandingSound::ShelfMushroomBounce => None,
        }
    }
    // LivingEntity.getFallDamageSound: Monster.getFallSounds is the hostile pair.
    fn living_fall_sound(&mut self, big: bool) -> Result<Option<&'static str>, String> {
        let monster = super::ai::is_monster(self.mob.species());
        Ok(Some(match (monster, big) {
            (true, true) => "entity.hostile.big_fall",
            (true, false) => "entity.hostile.small_fall",
            (false, true) => "entity.generic.big_fall",
            (false, false) => "entity.generic.small_fall",
        }))
    }
    fn entity_sound(
        &mut self,
        sound: Option<&'static str>,
        volume: f32,
        pitch: f32,
    ) -> Result<(), String> {
        // `ClientLevel.playSeededSound` plays a mob's `playSound` nowhere: the
        // server's broadcast is the one the rider hears, so the copy a client
        // drives keeps quiet.
        if let Some(name) = sound
            && !self.mob.silent
            && !self.mob.extra.client_side
        {
            self.events.push(self.mob.played_sound(name, volume, pitch));
        }
        Ok(())
    }
    fn block_sound(
        &mut self,
        position: BlockPos,
        sound: Option<&'static str>,
        volume: f32,
        pitch: f32,
    ) -> Result<(), String> {
        if let Some(name) = sound
            && !self.mob.extra.client_side
        {
            let at = [
                f64::from(position.x) + 0.5,
                f64::from(position.y) + 0.5,
                f64::from(position.z) + 0.5,
            ];
            self.events.push(MobEvent::Sound(name, at, volume, pitch));
        }
        Ok(())
    }
    fn broadcast_entity_event(&mut self, event: u8) -> Result<(), String> {
        let at = self.at();
        self.events.push(MobEvent::EntityEvent {
            mob: self.mob.id,
            event: event as i8,
            at,
        });
        Ok(())
    }
    fn destroy_block(&mut self, position: BlockPos, _drops: bool) -> Result<bool, String> {
        let air = self
            .w
            .registry
            .default_state("minecraft:air")
            .ok_or("missing air")?;
        let broken = self.w.world.block(position.x, position.y, position.z);
        let written = self.set_block(position, air, 3)?;
        // `Level.destroyBlock`: a destroy that happened is followed by
        // BLOCK_DESTROY with no source (`TurtleEggBlock.decreaseEggs`' last egg).
        if written {
            self.events.push(MobEvent::LandingGameEvent {
                event: "minecraft:block_destroy",
                at: [position.x, position.y, position.z],
                source: None,
                state: broken,
            });
        }
        Ok(written)
    }
    fn set_block(
        &mut self,
        position: BlockPos,
        state: BlockStateId,
        _: u32,
    ) -> Result<bool, String> {
        self.events.push(MobEvent::SetBlock {
            pos: [position.x, position.y, position.z],
            state,
        });
        Ok(true)
    }
    // Neighbour updates and the break particles ride on the host's SetBlock.
    // `FarmlandBlock.turnToBaseBlock` (BLOCK_CHANGE from the trampling mob) and
    // `TurtleEggBlock.decreaseEggs` (BLOCK_DESTROY with no source) post a game
    // event after the write.
    fn block_event(
        &mut self,
        kind: LandingEvent,
        position: BlockPos,
        state: BlockStateId,
        with_entity: bool,
    ) -> Result<(), String> {
        self.events.push(MobEvent::LandingGameEvent {
            event: match kind {
                LandingEvent::BlockChange => "minecraft:block_change",
                LandingEvent::BlockDestroy => "minecraft:block_destroy",
            },
            at: [position.x, position.y, position.z],
            source: with_entity.then_some(self.mob.id),
            state,
        });
        Ok(())
    }
    fn level_event(&mut self, _: i32, _: BlockPos, _: i32) -> Result<(), String> {
        Ok(())
    }
}
