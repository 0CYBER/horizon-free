//! Fluid immersion, swimming/current eligibility, fluid height updates, and water splashes.
use super::*;

impl Mob {
    pub fn fluid_jump_threshold(&self) -> f64 {
        // Breeze.getFluidJumpThreshold: its eye height.
        if self.species() == super::super::Species::Breeze {
            return self.eye_height();
        }
        if self.eye_height() < 0.4 { 0.0 } else { 0.4 }
    }
    pub fn is_in_liquid(&self) -> bool {
        self.fluids.in_water || self.fluids.in_lava
    }
    /// Whether the mob moves as in water: in water, or in a mod fluid that acts on entities
    /// unless lava is there too.
    pub fn moves_as_in_water(&self) -> bool {
        self.fluids.in_water || self.fluids.modded.is_some() && !self.fluids.in_lava
    }
    /// The depth of the mod fluid the mob is in when it `can_swim`, else 0.
    pub(super) fn swim_height(&self) -> f64 {
        self.fluids
            .modded
            .filter(|m| m.rules.can_swim)
            .map_or(0.0, |m| m.height)
    }
    /// `FloatGoal.canUse` and the brains' `Swim`: water, or a mod fluid that `can_swim`, deeper
    /// than the jump threshold, or lava.
    pub fn floats(&self) -> bool {
        self.fluids.water.max(self.swim_height()) > self.fluid_jump_threshold()
            || self.fluids.in_lava
    }
    /// `Entity.isPushedByFluid`: water animals, turtles, axolotls, frogs and
    /// nautiluses keep their own course.
    pub(super) fn pushed_by_fluid(&self) -> bool {
        use super::super::Species as S;
        // Drowned.isPushedByFluid: a drowned swimming after its target is not
        // pushed by the current, one walking the bottom is (`extra.flag` holds
        // the `isSwimming` that `Drowned.updateSwimming` sets).
        if self.species() == S::Drowned && self.extra.flag {
            return false;
        }
        !matches!(
            self.species(),
            S::Tadpole
                | S::Cod
                | S::Salmon
                | S::TropicalFish
                | S::Pufferfish
                | S::Squid
                | S::GlowSquid
                | S::Dolphin
                | S::Turtle
                | S::Axolotl
                | S::Frog
                | S::Nautilus
                | S::ZombieNautilus
        )
    }
    pub(super) fn affected_by_fluids(&self) -> bool {
        true
    }
    /// A boat that isn't underwater keeps only what lies above its top, and
    /// all of a passenger it reaches the head of, so a mob sitting in a boat
    /// on a lake is neither in the water (it burns in daylight, isn't pushed
    /// by the flow) nor splashes.
    pub(super) fn fluid_interaction(
        &self,
        w: &MobWorld,
        boat: Option<crate::motion::RiddenBoat>,
    ) -> (Fluids, bool, Option<Currents>) {
        let b = self.bounds();
        let Some(boat) = boat.filter(|boat| !boat.under_water) else {
            // The unmodified box: its currents come from the same scan,
            // unless this mob is not pushed by fluid and never reads them.
            return if self.pushed_by_fluid() {
                let (fluids, currents) = w.fluids_and_currents(b, self.eye_y());
                (fluids, true, Some(currents))
            } else {
                (w.fluids(b, self.eye_y()), true, None)
            };
        };
        // `fluids` deflates the box by 0.001 itself: the deflated top against
        // the boat's, and the deflated bottom raised to it, as vanilla does.
        let (lo, hi) = (b.min_position(), b.max_position());
        if boat.max_y >= hi.y - 0.001 {
            return (Fluids::default(), false, None);
        }
        let lo = Vec3::new(lo.x, lo.y.max(boat.max_y - 0.001), lo.z);
        (
            w.fluids_from(Aabb::new(lo, hi), b.min_position().y, self.eye_y()),
            false,
            None,
        )
    }
    /// The inputs `MobWorld::fluids_from` reads for the mob's own box, in the
    /// same arithmetic order, for comparing against a later measure.
    pub(super) fn fluid_measure_stamp(&self, w: &MobWorld) -> FluidMeasureStamp {
        let bounds = self.bounds();
        let b = bounds.deflate(Vec3::new(0.001, 0.001, 0.001));
        let (lo, hi) = (b.min_position(), b.max_position());
        FluidMeasureStamp {
            lo_bits: [lo.x.to_bits(), lo.y.to_bits(), lo.z.to_bits()],
            hi_bits: [hi.x.to_bits(), hi.y.to_bits(), hi.z.to_bits()],
            bottom_bits: bounds.min_position().y.to_bits(),
            eye_y_bits: self.eye_y().to_bits(),
            world_revision: w.world.revision,
            chunks_revision: w.world.chunks.membership_revision(),
            mod_effect_ticks: self.mod_effect_ticks,
        }
    }
    /// Clears the cached dry own-box fluid measure: a remote fluid state is
    /// not a local measurement of this world.
    pub fn clear_fluid_measure(&mut self) {
        self.fluid_measure = None;
    }
    /// Entity.updateFluidInteraction: the fluid state, then touching water
    /// resets the fall and entering it (after the first tick) splashes.
    pub(in crate::mobs) fn update_fluids(&mut self, w: &MobWorld, events: &mut Vec<MobEvent>) {
        let was_touching_water = self.fluids.in_water;
        let boat = self
            .fluids
            .boat
            .filter(|(id, _)| self.extra.mount == Some(*id));
        let (fluids, own_box, currents) = self.fluid_interaction(w, boat.map(|(_, b)| b));
        self.fluids = fluids;
        self.fluids.boat = boat;
        let stamp = (own_box && self.extra.mount.is_none() && self.fluids.is_dry())
            .then(|| self.fluid_measure_stamp(w));
        self.fluid_measure = stamp;
        // EntityFluidInteraction.applyCurrentTo: the flow pushes the mob.
        // A boat passenger's currents are read over its whole box, as
        // `pushed_by_currents` reads them; the scan's own box is the mob's.
        if (self.is_in_liquid() || self.fluids.modded.is_some()) && self.pushed_by_fluid() {
            self.velocity = match currents {
                Some(currents) => w.apply_fluid_currents(&currents, self.velocity),
                None => w.pushed_by_currents(self.bounds(), self.velocity),
            };
        }
        if self.fluids.in_water {
            self.fall_distance = 0.0;
            if !was_touching_water && !self.first_tick {
                // The splash is the mob's own: Horizon's mobs carry no
                // controlling passenger here.
                let _ = horizon_world::water_splash::water_splash(
                    &mut Splash { mob: self, events },
                    1_000_000,
                    None,
                );
            }
        }
    }
}

/// `Entity.doWaterSplashEffect` for a mob: its own random, its splash sound
/// (`getSwimSplashSound`), particles for the client and the SPLASH game event.
struct Splash<'a> {
    mob: &'a mut Mob,
    events: &'a mut Vec<MobEvent>,
}
impl horizon_world::water_splash::WaterSplashWorld for Splash<'_> {
    type Error = std::convert::Infallible;
    type Entity = ();
    type Sound = &'static str;
    fn this_entity(&self) {}
    fn controlling_passenger(&mut self) -> Result<Option<()>, Self::Error> {
        Ok(None)
    }
    fn velocity(&mut self, _: ()) -> Result<Vec3, Self::Error> {
        Ok(self.mob.velocity)
    }
    fn splash_sound(&mut self, high_speed: bool) -> Result<&'static str, Self::Error> {
        use super::super::Species;
        // Entity.getSwimSplashSound and getSwimHighSpeedSplashSound: the only
        // high-speed override is Player's, which never reaches here, so every
        // mob splashes generically when it enters fast. The slow overrides are
        // Monster's, the hoglin's, the dolphin's and the axolotl's.
        if high_speed {
            return Ok("entity.generic.splash");
        }
        let species = self.mob.species();
        Ok(match species {
            Species::Dolphin => "entity.dolphin.splash",
            Species::Axolotl => "entity.axolotl.splash",
            _ if species == Species::Hoglin || super::super::ai::is_monster(species) => {
                "entity.hostile.splash"
            }
            _ => "entity.generic.splash",
        })
    }
    fn random_float(&mut self) -> Result<f32, Self::Error> {
        Ok(self.mob.random.next_float())
    }
    fn random_double(&mut self) -> Result<f64, Self::Error> {
        Ok(self.mob.random.next_double())
    }
    fn play_sound(
        &mut self,
        sound: &'static str,
        volume: f32,
        pitch: f32,
    ) -> Result<(), Self::Error> {
        if !self.mob.silent {
            // A hostile mob's fast-entry `entity.generic.splash` is Hostile.
            self.events
                .push(self.mob.played_sound(sound, volume, pitch));
        }
        Ok(())
    }
    fn position(&self) -> Vec3 {
        self.mob.position
    }
    fn width(&self) -> f32 {
        self.mob.width()
    }
    fn particle(
        &mut self,
        kind: horizon_world::water_splash::SplashParticle,
        position: Vec3,
        velocity: Vec3,
    ) -> Result<(), Self::Error> {
        self.events.push(MobEvent::ParticleAt {
            kind: match kind {
                horizon_world::water_splash::SplashParticle::Bubble => "bubble",
                horizon_world::water_splash::SplashParticle::Splash => "splash",
            },
            at: [position.x, position.y, position.z],
            velocity: [velocity.x, velocity.y, velocity.z],
        });
        Ok(())
    }
    fn splash_event(&mut self) -> Result<(), Self::Error> {
        self.events.push(MobEvent::GameEvent {
            event: "minecraft:splash",
            at: [
                self.mob.position.x,
                self.mob.position.y,
                self.mob.position.z,
            ],
            source: self.mob.id,
            state: horizon_world::registry::BlockStateId(0),
        });
        Ok(())
    }
}

/// `Entity.doWaterSplashEffect` for a mob this window is drawing.
/// `Level.addParticle` runs on the client. `ClientLevel.playSeededSound`
/// ignores `Entity.playSound` (`except` is null), and the SPLASH game event
/// stays on the server, so only the bubble and splash particles are kept.
pub fn client_water_splash(mob: &mut Mob, out: &mut Vec<MobEvent>) {
    let mut events = Vec::new();
    let _ = horizon_world::water_splash::water_splash(
        &mut Splash {
            mob,
            events: &mut events,
        },
        1_000_000,
        None,
    );
    out.extend(
        events
            .into_iter()
            .filter(|event| matches!(event, MobEvent::ParticleAt { .. })),
    );
}
