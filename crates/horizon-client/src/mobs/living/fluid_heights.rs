//! A mob's fluid heights and the fluid at its eyes (`Entity.updateFluidHeightAndDoFluidPushing`,
//! `updateFluidOnEyes`), as its tick reads them over the scene.
mod fluid_summary;
use super::super::MobWorld;
use super::{Currents, FlowScene, Fluids};
use crate::blocks::Fluid;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::jmath::Floor;
use horizon_core::position::BlockPos;
use horizon_world::entity_fluid::ModFluidImmersion;
use horizon_world::registry::BlockStateId;

impl MobWorld<'_> {
    /// FluidState.getHeight: a full block under the same fluid, else amount / 9.
    pub fn fluid_height(&self, x: i32, y: i32, z: i32) -> (Fluid, f64) {
        let id = self.world.block(x, y, z);
        let f = self.facts.get(id);
        if f.fluid == Fluid::None {
            return (Fluid::None, 0.0);
        }
        if self.same_fluid(f.fluid, id, self.world.block(x, y + 1, z)) {
            return (f.fluid, 1.0);
        }
        (f.fluid, f64::from(f.fluid_level) / 9.0)
    }
    /// Whether `other` holds the `fluid` of the block `id`: two mod fluids are not the same one.
    fn same_fluid(&self, fluid: Fluid, id: BlockStateId, other: BlockStateId) -> bool {
        let kind = |id| self.fluid_tables.fluid(id).kind();
        self.facts.get(other).fluid == fluid
            && (fluid != Fluid::Modded || kind(id).same_family(kind(other)))
    }
    /// Entity.updateFluidHeightAndDoFluidPushing heights over the deflated box,
    /// measured from the box's own bottom.
    pub fn fluids(&self, bounds: Aabb, eye_y: f64) -> Fluids {
        self.fluids_from(bounds, bounds.min_position().y, eye_y)
    }
    /// [`Self::fluids`] for a fluid interaction box another than the entity's
    /// (a boat passenger's): `EntityFluidInteraction.update` finds the fluids
    /// in `bounds` deflated by 0.001 and measures each depth from `bottom`, the
    /// entity's own box bottom (`getBoundingBox().minY`).
    pub fn fluids_from(&self, bounds: Aabb, bottom: f64, eye_y: f64) -> Fluids {
        self.fluids_inner(bounds, bottom, eye_y, false).0
    }
    /// [`Self::fluids`] with the currents of the same scan
    /// (`Entity.updateFluidHeightAndDoFluidPushing`): the heights and the
    /// current accumulators over the deflated box, measured from the box's
    /// own bottom, in the one pass over its cells the two used to take.
    pub fn fluids_and_currents(&self, bounds: Aabb, eye_y: f64) -> (Fluids, Currents) {
        self.fluids_inner(bounds, bounds.min_position().y, eye_y, true)
    }
    fn fluids_inner(
        &self,
        bounds: Aabb,
        bottom: f64,
        eye_y: f64,
        want_currents: bool,
    ) -> (Fluids, Currents) {
        let b = bounds.deflate(Vec3::new(0.001, 0.001, 0.001));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut out = Fluids::default();
        // The eye column below, in the box but for a box thinner than the
        // deflation.
        let (ex, ez) = (
            ((lo.x + hi.x) / 2.0).floor_i32(),
            ((lo.z + hi.z) / 2.0).floor_i32(),
        );
        // Most boxes are in sections without a fluid: no cell to read.
        let cells = (
            [
                (lo.x.floor_i32()).min(ex),
                lo.y.floor_i32(),
                (lo.z.floor_i32()).min(ez),
            ],
            [
                (hi.x.ceil_i32() - 1).max(ex),
                hi.y.ceil_i32() - 1,
                (hi.z.ceil_i32() - 1).max(ez),
            ],
        );
        if !fluid_summary::may_hold_fluid(self.world, self.facts, cells.0, cells.1) {
            return (out, Currents::default());
        }
        let mut currents = Currents::default();
        let mut scene = FlowScene(self);
        for x in lo.x.floor_i32()..=(hi.x.ceil_i32() - 1) {
            for y in lo.y.floor_i32()..=(hi.y.ceil_i32() - 1) {
                for z in lo.z.floor_i32()..=(hi.z.ceil_i32() - 1) {
                    // `fluid_height` with the cell's state read once for both
                    // answers: its own fluid, else the height the block above
                    // leaves it.
                    let id = self.world.block(x, y, z);
                    let f = self.facts.get(id);
                    let (fluid, h) = if f.fluid == Fluid::None {
                        (Fluid::None, 0.0)
                    } else if self.same_fluid(f.fluid, id, self.world.block(x, y + 1, z)) {
                        (f.fluid, 1.0)
                    } else {
                        (f.fluid, f64::from(f.fluid_level) / 9.0)
                    };
                    if fluid != Fluid::None {
                        let top = f64::from(y) + h;
                        if top >= lo.y {
                            let depth = top - bottom;
                            match fluid {
                                Fluid::Water => {
                                    out.water = out.water.max(depth);
                                    out.in_water |= depth > 0.0;
                                }
                                Fluid::Lava => {
                                    out.lava = out.lava.max(depth);
                                    out.in_lava |= depth > 0.0;
                                }
                                // A mod's fluid is in neither tag: it acts on entities only
                                // as its own declaration says.
                                Fluid::Modded => {
                                    let kind = self.fluid_tables.fluid(id).kind();
                                    if depth > 0.0
                                        && let Some(rules) = kind.entity_rules()
                                    {
                                        let this = ModFluidImmersion {
                                            fluid: kind,
                                            rules,
                                            height: depth,
                                            fall_distance_modifier: rules.fall_distance_modifier,
                                        };
                                        out.modded =
                                            Some(out.modded.map_or(this, |m| m.deepest(this)));
                                    }
                                }
                                Fluid::None => {}
                            }
                        }
                    }
                    if want_currents {
                        // `fluid_currents` over this cell: bucketed by the
                        // fluid state, its surface the height above, so a
                        // state the facts call no fluid still pushes here.
                        let state = self.fluid_tables.fluid(id);
                        let Some(current) = currents.of(state.kind()) else {
                            continue;
                        };
                        let surface = f64::from(y) + h;
                        if surface >= lo.y {
                            current.height = current.height.max(surface - bottom);
                            let mut flow = crate::motion::pushing_flow(
                                self.loop_context,
                                &mut scene,
                                state,
                                BlockPos::new(x, y, z),
                            )
                            .unwrap_or(Vec3::ZERO);
                            if current.height < 0.4 {
                                flow = flow.scale(current.height);
                            }
                            current.accumulate(flow);
                        }
                    }
                }
            }
        }
        // EntityFluidInteraction.update: the eyes are in a fluid block of
        // the box in the entity's column, between its bottom and its height
        // for the camera, for water and for lava.
        for y in lo.y.floor_i32()..=(hi.y.ceil_i32() - 1) {
            let (fluid, h) = self.fluid_height(ex, y, ez);
            // `updateFluidOnEyes` tracks every fluid tag, water and lava, and a mod's fluid
            // that acts on entities.
            let mut drowns = false;
            let eyes = match fluid {
                Fluid::Water => &mut out.eye_in_water,
                Fluid::Lava => &mut out.eye_in_lava,
                Fluid::Modded => {
                    let kind = self.fluid_tables.fluid(self.world.block(ex, y, ez)).kind();
                    let Some(rules) = kind.entity_rules() else {
                        continue;
                    };
                    drowns = rules.can_drown;
                    &mut out.eye_in_modded
                }
                Fluid::None => continue,
            };
            if f64::from(y) + h < lo.y || eye_y < f64::from(y) {
                continue;
            }
            let state = self.world.block(ex, y, ez);
            let source = self
                .registry
                .state(state)
                .and_then(|s| s.properties.get("level"))
                .is_none_or(|l| l == "0");
            let above = self.facts.get(self.world.block(ex, y + 1, ez));
            let camera = if source && above.sturdy_full & 1 != 0 {
                1.0
            } else {
                h
            };
            if eye_y <= f64::from(y) + camera {
                *eyes = true;
                out.eye_in_drowning |= drowns;
            }
        }
        (out, currents)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Mob;
    use horizon_core::geometry::{Aabb, Vec3};
    use std::sync::Arc;

    /// Lava sources fill x 0..=4 and water sources x 5..=9, z 0..=4, y 0..=2: each surface is
    /// at 2 + 8/9. A zombie (1.95 tall, 0.6 wide) standing at y 1 is that surface less 1 deep,
    /// measured from its own bottom, not the box deflated by 0.001: in lava, in water, in both
    /// at once where the two meet (a tie), and in neither out at x 12.5. A boat passenger's
    /// raised box still measures from the passenger's bottom. Its eyes (y + 1.74) are in lava
    /// at y 1, and in air at y 2.5 while its feet stay in.
    #[test]
    #[ignore = "daily"]
    fn a_mob_measures_fluids_from_its_bottom_and_tracks_lava_at_its_eyes() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let lava = registry.default_state("minecraft:lava").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            for x in 0..=9 {
                for z in 0..=4 {
                    for y in 0..=2 {
                        world
                            .set(x, y, z, if x <= 4 { lava } else { water })
                            .unwrap();
                    }
                }
            }
        };
        let mut seen = None;
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mob = |x: f64, y: f64| Mob::new(1, kind.clone(), Vec3::new(x, y, 2.5), 0.0);
            let at = |x: f64, y: f64| {
                let m = mob(x, y);
                w.fluids(m.bounds(), y + m.eye_height())
            };
            // A passenger box raised to a boat top at 2.5, as `fluid_interaction` builds it.
            let passenger = mob(7.5, 1.0);
            let b = passenger.bounds();
            let raised = Aabb::new(
                Vec3::new(b.min_position().x, 2.5 - 0.001, b.min_position().z),
                b.max_position(),
            );
            let boat = w.fluids_from(raised, b.min_position().y, 1.0 + passenger.eye_height());
            seen = Some([
                at(2.5, 1.0),
                at(7.5, 1.0),
                at(5.0, 1.0),
                at(12.5, 1.0),
                at(2.5, 2.5),
                boat,
            ]);
        });
        if !ran {
            eprintln!("Prepared mob data unavailable; the mob fluid checks did not run");
            return;
        }
        let [lava, water, tie, neither, shallow, boat] = seen.expect("the world ran");
        let depth = 2.0 + 8.0 / 9.0 - 1.0;
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(lava.in_lava && !lava.in_water && near(lava.lava, depth) && lava.water == 0.0);
        assert!(lava.eye_in_lava && !lava.eye_in_water);
        assert!(water.in_water && !water.in_lava && near(water.water, depth) && water.lava == 0.0);
        assert!(tie.in_water && tie.in_lava && near(tie.water, depth) && near(tie.lava, depth));
        assert!(!neither.in_water && !neither.in_lava);
        assert_eq!((neither.water, neither.lava), (0.0, 0.0));
        assert!(shallow.in_lava && !shallow.eye_in_lava);
        assert!(near(shallow.lava, 2.0 + 8.0 / 9.0 - 2.5));
        assert!(boat.in_water && near(boat.water, depth));
    }

    /// A zombie standing in a water source whose east neighbour is one level lower is pushed
    /// east by vanilla's 0.014 (`EntityFluidInteraction.applyCurrentTo`: the flow, normalised,
    /// times 0.014, from rest) by the tick's `update_fluids`. A zombie 36 blocks up, in a chunk
    /// section with no fluid, is neither in water nor pushed.
    #[test]
    #[ignore = "daily"]
    fn update_fluids_pushes_a_mob_along_the_flow_and_leaves_a_dry_one_alone() {
        let build = |world: &mut crate::world::World,
                     registry: &horizon_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((1, 1), Arc::new(crate::chunk::Chunk::empty(1, 1)));
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            let mut flowing_state = registry.state(water).unwrap().clone();
            flowing_state.properties.insert("level".into(), "1".into());
            let flowing = registry.resolve(&flowing_state).unwrap();
            for x in 19..=21 {
                for z in 19..=21 {
                    world.set(x, 3, z, stone).unwrap();
                    world
                        .set(x, 4, z, if x == 21 && z == 20 { flowing } else { water })
                        .unwrap();
                }
            }
        };
        let mut seen = None;
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let tick = |y: f64| {
                let mut m = Mob::new(1, kind.clone(), Vec3::new(20.5, y, 20.5), 0.0);
                m.update_fluids(w, &mut Vec::new());
                (m.fluids.in_water, m.velocity)
            };
            seen = Some([tick(4.0), tick(40.0)]);
        });
        if !ran {
            eprintln!("Prepared mob data unavailable; the mob fluid checks did not run");
            return;
        }
        let [(wet, pushed), (dry, still)] = seen.expect("the world ran");
        assert!(wet);
        assert!((pushed.x - 0.014).abs() < 1e-12, "pushed {pushed:?}");
        assert!(pushed.y == 0.0 && pushed.z == 0.0, "pushed {pushed:?}");
        assert!(!dry);
        assert_eq!(still, Vec3::ZERO);
    }
}
