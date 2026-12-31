//! The bodies of a frame's ordinary mobs posed on the frame pool. Each part of
//! the pool poses a run of mobs into its own [`SkinFrame`], reading the model
//! store together; the game then appends them to the frame's one mob by mob, in
//! the order it draws them, so the jobs and their output vertices are the ones
//! a single thread writes. A mob whose model the store lacks is left to the
//! game, which stores it and draws it in its place.

use super::held::{self, HandItems};
use super::render::{self, HeldTransforms, RenderPacks, WornArmor};
use super::skin::{Rotations, Skin, SkinModels};
use super::{Mob, MobData};
use crate::gfx::entity_skin::{SkinFrame, SkinJob};
use crate::mesher::Vertex;
use std::cell::RefCell;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

/// Fewer bodies than this are posed where they are drawn: waking the helpers
/// costs more than they save.
pub const MIN_BODIES: usize = 48;

/// One mob's body to pose.
pub struct Body<'a> {
    pub mob: &'a Mob,
    pub light: u32,
    pub worn: WornArmor<'a>,
    /// This frame or a later replay uses the posed bounds.
    pub collect_bounds: bool,
    /// Its hands are drawn after it, if they can be ([`held::only_hands`]).
    pub held: bool,
}

/// One part of the pool's run of mobs.
#[derive(Default)]
struct Chunk {
    frame: SkinFrame,
    out: Vec<Vertex>,
    bodies: Vec<Posed>,
}

/// Where one mob's draws are in its chunk.
struct Posed {
    parts: Range<usize>,
    jobs: Range<usize>,
    vertices: Range<u32>,
    out: Range<usize>,
    bounds: Option<(glam::Vec3, glam::Vec3)>,
    hands: [Option<glam::Mat4>; 2],
    held: bool,
    missed: bool,
}

/// What [`Bodies::append`] added for one mob: the bounds of what it drew on the
/// GPU, and where its hands hold.
pub struct Appended {
    pub bounds: Option<(glam::Vec3, glam::Vec3)>,
    pub hands: HeldTransforms,
    /// Its hands' items are among the draws.
    pub held: bool,
}

/// The posed bodies, taken in the order they were given.
pub struct Bodies {
    chunks: Vec<Chunk>,
    chunk: usize,
    /// The bodies in the chunks before `chunk`.
    before: usize,
}

thread_local! {
    /// The render thread's spare chunks: their buffers keep their size from frame to frame.
    static SPARE: RefCell<Vec<Chunk>> = const { RefCell::new(Vec::new()) };
    static ROTATIONS: RefCell<Rotations> = RefCell::new(Rotations::default());
}

/// Poses `bodies` against `models` on the frame pool.
#[expect(
    clippy::too_many_arguments,
    reason = "the frame's shared reads, borrowed apart from the game"
)]
pub fn pose(
    models: &SkinModels,
    bodies: &[Body<'_>],
    alpha: f32,
    camera: glam::DVec3,
    sprites: &std::collections::HashMap<String, crate::hud::Rect>,
    data: &MobData,
    packs: &RenderPacks<'_>,
    items: Option<&HandItems<'_>>,
) -> Bodies {
    let spare = Mutex::new(SPARE.take());
    let mut chunks = Vec::new();
    crate::par::extend_frame(bodies, true, &mut chunks, |part, done| {
        let mut chunk: Chunk = spare
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop()
            .unwrap_or_default();
        chunk.frame.clear_draws();
        chunk.out.clear();
        chunk.bodies.clear();
        let lookup = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        ROTATIONS.with_borrow_mut(|rotations| {
            for body in part {
                let (jobs, parts, vertices) = chunk.frame.mark();
                let start = chunk.out.len();
                let mut hands = HeldTransforms::default();
                let mut skin = Skin::shared(models, rotations, &mut chunk.frame)
                    .with_bounds(body.collect_bounds);
                render::render_skinned_with_packs(
                    body.mob,
                    alpha,
                    camera,
                    &lookup,
                    body.light,
                    data,
                    packs,
                    &body.worn,
                    &[],
                    Default::default(),
                    None,
                    &mut chunk.out,
                    &mut skin,
                    Some(&mut hands),
                );
                let mut held = false;
                if let Some(items) = items.filter(|_| body.held && !skin.missed) {
                    let (body_mark, bounds) = (skin.frame.mark(), skin.bounds);
                    held = held::draw(
                        body.mob, alpha, camera, body.light, data, &hands, items, &mut skin,
                    );
                    if !held {
                        skin.frame.truncate(body_mark);
                        skin.bounds = bounds;
                    }
                }
                let (bounds, missed) = (skin.bounds, skin.missed);
                chunk.bodies.push(Posed {
                    parts: parts..chunk.frame.parts.len(),
                    jobs: jobs..chunk.frame.jobs.len(),
                    vertices: vertices..chunk.frame.vertices,
                    out: start..chunk.out.len(),
                    bounds,
                    hands: hands.0,
                    held,
                    missed,
                });
            }
        });
        done.push(chunk);
    });
    SPARE.set(spare.into_inner().unwrap_or_else(PoisonError::into_inner));
    Bodies {
        chunks,
        chunk: 0,
        before: 0,
    }
}

impl Bodies {
    /// Appends the draws of body `index` of those given, never one before the
    /// last asked for, to `frame` and `out`; `None` when it has to be drawn here
    /// instead.
    pub fn append(
        &mut self,
        index: usize,
        frame: &mut SkinFrame,
        out: &mut Vec<Vertex>,
    ) -> Option<Appended> {
        while index - self.before >= self.chunks.get(self.chunk)?.bodies.len() {
            self.before += self.chunks[self.chunk].bodies.len();
            self.chunk += 1;
        }
        let chunk = &self.chunks[self.chunk];
        let posed = &chunk.bodies[index - self.before];
        if posed.missed {
            return None;
        }
        out.extend_from_slice(&chunk.out[posed.out.clone()]);
        let parts = (frame.parts.len() as u32).wrapping_sub(posed.parts.start as u32);
        let dst = frame.vertices.wrapping_sub(posed.vertices.start);
        frame
            .parts
            .extend_from_slice(&chunk.frame.parts[posed.parts.clone()]);
        frame.jobs.extend(
            chunk.frame.jobs[posed.jobs.clone()]
                .iter()
                .map(|&job| SkinJob {
                    part: job.part.wrapping_add(parts),
                    dst: job.dst.wrapping_add(dst),
                    ..job
                }),
        );
        frame.vertices += posed.vertices.end - posed.vertices.start;
        Some(Appended {
            bounds: posed.bounds,
            hands: HeldTransforms(posed.hands),
            held: posed.held,
        })
    }
}

impl Drop for Bodies {
    fn drop(&mut self) {
        let chunks = std::mem::take(&mut self.chunks);
        let _ = SPARE.try_with(|spare| spare.borrow_mut().extend(chunks));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::MobTypes;
    use std::sync::Arc;

    #[test]
    fn appended_bodies_are_the_draws_one_thread_writes() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client/26.4.1");
        if !root.join("entity-models.json").exists() {
            eprintln!("no prepared resources: skipped");
            return;
        }
        let types = MobTypes::load(&root).unwrap();
        let data = MobData {
            states: Vec::new(),
            placements: Default::default(),
            heightmaps: Default::default(),
            animations: MobData::load_animations(&root),
            biome_tags: Default::default(),
            entity_tags: Default::default(),
            villager_hats: Default::default(),
            cem: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            pois: Default::default(),
            species_placements: Default::default(),
            mod_spawns: Default::default(),
            resolved: Default::default(),
        };
        let rect = crate::hud::Rect {
            u0: 0.25,
            v0: 0.5,
            u1: 0.75,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        let mobs: Vec<Mob> = ["husk", "cow", "villager", "spider", "sheep", "piglin"]
            .iter()
            .cycle()
            .take(60)
            .enumerate()
            .map(|(i, name)| {
                let kind = Arc::new(types.types[&format!("minecraft:{name}")].clone());
                let at = horizon_core::geometry::Vec3::new(i as f64, 64.0, 3.0);
                let mut m = Mob::new(i as u32 + 1, kind, at, 20.0 * i as f32);
                m.limb_speed = 0.6;
                m.limb_position = i as f32;
                m
            })
            .collect();
        let sprites: std::collections::HashMap<String, crate::hud::Rect> = mobs
            .iter()
            .flat_map(|m| render::layers(m, 0.0, &Default::default()))
            .map(|l| l.texture.to_string())
            .chain(mobs.iter().map(|m| render::body(m).1.into_owned()))
            .map(|name| (name, rect))
            .collect();
        let lookup = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let camera = glam::DVec3::new(0.0, 65.0, -6.0);
        let packs = render::packs(&data);
        let bodies: Vec<Body> = mobs
            .iter()
            .map(|mob| Body {
                mob,
                light: 0x50a0,
                worn: Default::default(),
                collect_bounds: true,
                held: false,
            })
            .collect();
        let mut models = SkinModels::default();
        let mut serial = SkinFrame::default();
        let draw = |models: &mut SkinModels, frame: &mut SkinFrame, mob: &Mob| {
            let mut skin = Skin::new(models, frame);
            render::render_skinned_with_packs(
                mob,
                0.4,
                camera,
                &lookup,
                0x50a0,
                &data,
                &packs,
                &Default::default(),
                &[],
                Default::default(),
                None,
                &mut Vec::new(),
                &mut skin,
                None,
            );
            skin.bounds
        };
        let posed = |models: &SkinModels, part| {
            pose(models, part, 0.4, camera, &sprites, &data, &packs, None)
        };
        // A model the store lacks is the caller's to draw.
        let mut frame = SkinFrame::default();
        assert!(
            posed(&models, &bodies[..1])
                .append(0, &mut frame, &mut Vec::new())
                .is_none()
        );
        let bounds: Vec<_> = mobs
            .iter()
            .map(|m| draw(&mut models, &mut serial, m))
            .collect();
        // Two runs of the pool, as two of its parts leave them.
        let mut run = posed(&models, &bodies[..5]);
        let mut rest = posed(&models, &bodies[5..]);
        run.chunks.append(&mut rest.chunks);
        let mut frame = SkinFrame::default();
        for (i, expected) in bounds.iter().enumerate() {
            let added = run.append(i, &mut frame, &mut Vec::new()).unwrap();
            assert_eq!(added.bounds, *expected, "mob {i}");
        }
        assert!(serial.vertices > 0);
        assert_eq!(frame.vertices, serial.vertices);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&frame.parts),
            bytemuck::cast_slice::<_, u8>(&serial.parts)
        );
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&frame.jobs),
            bytemuck::cast_slice::<_, u8>(&serial.jobs)
        );
    }
}
