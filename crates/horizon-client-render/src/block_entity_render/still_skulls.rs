//! Still heads and lectern books, kept per section and drawn as instances: each distinct
//! model's vertices once, and 20 bytes a block. A section is built again only when its blocks,
//! light or block entities change, or a player head's skin does, so a wall of heads costs a
//! frame nothing per head (`gfx/still_skulls.rs` draws them).

use super::*;
use std::sync::Arc;

/// Distinct vertices the mesh texture holds; a head needing more is drawn every frame.
const MAX_CORNERS: usize = 1 << 17;

/// A mesh vertex as the shader reads it: a [`Vertex`]'s eleven words and a spare one.
pub type SkullCorner = [u32; 12];

/// One still model, with its block, where its mesh starts and the block's light in
/// [`vertex_light`]'s form.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkullInstance {
    pub block: [i32; 3],
    pub mesh: u32,
    pub light: u32,
}

/// Models of one section with the same vertex count share a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkullRun {
    pub vertices: u32,
    pub first: u32,
    pub count: u32,
}

/// The still heads and books of a section.
#[derive(Clone, Debug)]
pub struct SkullSection {
    pub section: [i32; 3],
    /// Changes whenever `instances` do.
    pub revision: u64,
    pub instances: Arc<[SkullInstance]>,
    pub runs: Arc<[SkullRun]>,
}

/// The still heads and books a frame draws.
#[derive(Clone, Debug, Default)]
pub struct StillSkullFrame {
    pub corners: Arc<Vec<SkullCorner>>,
    /// Changes whenever `corners` does.
    pub corners_revision: u64,
    pub sections: Vec<SkullSection>,
}

/// A section's block entities as the frame offers them.
pub struct SkullCandidates<'a> {
    pub section: [i32; 3],
    pub blocks: &'a [([i32; 3], u32)],
    pub revision: StaticSectionRevision,
    /// Whether the view holds the section: a section out of it keeps its heads, undrawn.
    pub in_view: bool,
}

/// What a section leaves to the per-frame path: all of its block entities, or those that are
/// not still heads.
pub enum Rest<'a> {
    All(&'a [([i32; 3], u32)]),
    Some(Arc<[([i32; 3], u32)]>),
}

impl std::ops::Deref for Rest<'_> {
    type Target = [([i32; 3], u32)];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::All(blocks) => blocks,
            Self::Some(blocks) => blocks,
        }
    }
}

/// What the game knows of the heads that the [`Scene`] does not tell.
pub struct SkullWorld<'a> {
    /// `BlockEntities::sign_revision`, which skulls bump too: changes when a head may have been
    /// removed or replaced, or its profile changed. A client ticking a dragon or piglin head
    /// leaves it alone.
    pub data_revision: u64,
    /// Whether the block entity still draws at its position (not carried by a piston).
    pub live: &'a dyn Fn([i32; 3], u32) -> bool,
    /// The identity of the profile of the player head at a position; `None` without one.
    pub profile: &'a dyn Fn([i32; 3]) -> Option<u64>,
    /// Heads with a profile are drawn every frame (Improved Transparency sorts them).
    pub profiles_every_frame: bool,
}

/// The skin a head with a profile shows, with where the atlas has it.
type SkinLook = (Option<String>, Option<[u32; 6]>);

#[derive(Default)]
struct KeptSection {
    revision: StaticSectionRevision,
    /// `None` where the section has no instances: its blocks all draw every frame.
    rest: Option<Arc<[([i32; 3], u32)]>>,
    drawn: Option<SkullSection>,
    /// The kept heads' positions, states and profiles, checked when the block entity data
    /// changes: one may be gone before the remesh, and a blank head may have gained a profile.
    heads: Vec<([i32; 3], u32, Option<u64>)>,
    /// Taking a book changes the block state without bumping the skull data revision.
    /// Check just the lecterns against the live blocks while waiting for a remesh.
    books: Vec<([i32; 3], u32)>,
    /// Each distinct profile of the section's heads, a head with it and the skin it was built
    /// with.
    skins: Vec<(u64, [i32; 3], SkinLook)>,
    seen: u64,
}

#[derive(Default)]
pub(super) struct StillSkulls {
    sections: FxHashMap<[i32; 3], KeptSection>,
    corners: Arc<Vec<SkullCorner>>,
    corners_revision: u64,
    /// First corner and count of each mesh, by state and skin.
    meshes: FxHashMap<(u32, SkinLook), (u32, u32)>,
    /// Atlas, light directions and models the meshes were made with, and whether heads with a
    /// profile were left out.
    built_for: Option<(u64, bool, usize, bool)>,
    /// The routing table that kept watched heads and lecterns in the frame stream.
    watched: Option<Arc<[u8]>>,
    data_revision: u64,
    frame: u64,
    /// A mesh did not fit since the last frame.
    full: bool,
}

impl StillSkulls {
    fn drop_meshes(&mut self) {
        self.meshes.clear();
        self.corners = Arc::default();
        self.corners_revision = next_static_snapshot_revision();
    }

    /// The vertices of the meshes a kept section draws.
    fn corners_in_use(&self) -> usize {
        let used: crate::fast_hash::FxHashSet<u32> = self
            .sections
            .values()
            .filter_map(|section| section.drawn.as_ref())
            .flat_map(|drawn| drawn.instances.iter().map(|head| head.mesh))
            .collect();
        let used = self
            .meshes
            .values()
            .filter(|(first, _)| used.contains(first));
        used.map(|(_, count)| *count as usize).sum()
    }
}

fn skin_look(scene: &Scene, pos: [i32; 3]) -> SkinLook {
    let name = (scene.skull)(pos);
    let rect = name
        .as_deref()
        .and_then(|name| sprite_rect_key(scene, name));
    (name, rect)
}

impl BlockEntityRenderer {
    /// Sorts the frame's sections of block entities into still heads and books, drawn as
    /// instances, and the rest, which the caller draws as before. The rest comes back in the
    /// sections' order, one entry each.
    pub fn still_skulls<'a>(
        &self,
        scene: &Scene,
        world: &SkullWorld,
        candidates: impl Iterator<Item = SkullCandidates<'a>>,
    ) -> (Vec<Rest<'a>>, StillSkullFrame) {
        let shapes = self.shapes();
        let mut kept = self.still.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = &mut *kept;
        let built_for = (
            scene.atlas_revision,
            scene.nether,
            Arc::as_ptr(&shapes) as usize,
            world.profiles_every_frame,
        );
        let watched = scene.submission.map(|s| s.states());
        let same_routes = match (kept.watched.as_ref(), watched) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if kept.built_for != Some(built_for) || !same_routes {
            kept.watched = watched.cloned();
            kept.built_for = Some(built_for);
            kept.sections.clear();
            kept.drop_meshes();
        }
        let data_changed = kept.data_revision != world.data_revision;
        kept.data_revision = world.data_revision;
        kept.frame += 1;
        // Each profile is asked for its skin once a frame, however many heads hold it: the ask
        // also keeps a downloaded skin in the atlas.
        let mut looks = FxHashMap::<u64, SkinLook>::default();
        let mut rest = Vec::new();
        let mut frame = StillSkullFrame::default();
        for candidate in candidates {
            let built = kept
                .sections
                .get(&candidate.section)
                .is_some_and(|section| {
                    section.revision == candidate.revision
                        && section
                            .books
                            .iter()
                            .all(|&(pos, state)| (world.live)(pos, state))
                        && (!data_changed
                            || section.heads.iter().all(|&(pos, state, profile)| {
                                (world.live)(pos, state)
                                    && self.profile(world, pos, state) == profile
                            }))
                        && section.skins.iter().all(|(profile, pos, look)| {
                            looks
                                .entry(*profile)
                                .or_insert_with(|| skin_look(scene, *pos))
                                == look
                        })
                });
            if !built {
                let section =
                    self.build_skull_section(kept, &shapes, scene, world, &candidate, &mut looks);
                kept.sections.insert(candidate.section, section);
            }
            let section = kept
                .sections
                .get_mut(&candidate.section)
                .expect("built above");
            section.seen = kept.frame;
            rest.push(match &section.rest {
                Some(rest) => Rest::Some(rest.clone()),
                None => Rest::All(candidate.blocks),
            });
            if candidate.in_view
                && let Some(drawn) = &section.drawn
            {
                frame.sections.push(drawn.clone());
            }
        }
        let now = kept.frame;
        kept.sections.retain(|_, section| section.seen == now);
        frame.corners = kept.corners.clone();
        frame.corners_revision = kept.corners_revision;
        // Meshes no head uses any more go: all of them once no section has a head, and, when
        // one did not fit, once a quarter of the room is unused. This frame keeps its copy; a
        // view that needs more than the room keeps what fits and draws the rest every frame.
        if std::mem::take(&mut kept.full) && kept.corners_in_use() <= MAX_CORNERS / 4 * 3 {
            kept.sections.clear();
            kept.drop_meshes();
        } else if !kept.meshes.is_empty()
            && kept
                .sections
                .values()
                .all(|section| section.drawn.is_none())
        {
            kept.drop_meshes();
            frame.corners = Arc::default();
        }
        (rest, frame)
    }

    /// Forgets the kept heads, for a frame that draws them all itself.
    pub fn forget_still_skulls(&self) {
        let mut kept = self.still.lock().unwrap_or_else(PoisonError::into_inner);
        if !kept.sections.is_empty() || !kept.meshes.is_empty() {
            *kept = StillSkulls::default();
        }
    }

    fn build_skull_section(
        &self,
        kept: &mut StillSkulls,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        world: &SkullWorld,
        candidate: &SkullCandidates,
        looks: &mut FxHashMap<u64, SkinLook>,
    ) -> KeptSection {
        let mut section = KeptSection {
            revision: candidate.revision,
            ..Default::default()
        };
        let mut rest = Vec::new();
        // Vertex count, then instance.
        let mut instances = Vec::<(u32, SkullInstance)>::new();
        for &(pos, state) in candidate.blocks {
            match self.still_mesh(kept, shapes, scene, world, pos, state, looks) {
                Some((mesh, vertices, profile)) => {
                    let book = matches!(self.kind(state), Kind::Lectern { .. });
                    if !(world.live)(pos, state) {
                        // A book can return before the remesh. The ordinary list checks
                        // liveness on every visit, including when this section is reused.
                        if book {
                            rest.push((pos, state));
                        }
                        continue;
                    }
                    let id = profile.as_ref().map(|(profile, _)| *profile);
                    if let Some((profile, look)) = profile
                        && !section.skins.iter().any(|(known, ..)| *known == profile)
                    {
                        section.skins.push((profile, pos, look));
                    }
                    let light = vertex_light(scene.world.light(pos[0], pos[1], pos[2]));
                    let block = pos;
                    instances.push((vertices, SkullInstance { block, mesh, light }));
                    if book {
                        section.books.push((pos, state));
                    } else {
                        section.heads.push((pos, state, id));
                    }
                }
                None => rest.push((pos, state)),
            }
        }
        if instances.is_empty() {
            return section;
        }
        instances.sort_by_key(|(vertices, _)| *vertices);
        let mut runs = Vec::<SkullRun>::new();
        for (index, (vertices, _)) in instances.iter().enumerate() {
            match runs.last_mut() {
                Some(run) if run.vertices == *vertices => run.count += 1,
                _ => runs.push(SkullRun {
                    vertices: *vertices,
                    first: index as u32,
                    count: 1,
                }),
            }
        }
        section.rest = Some(rest.into());
        section.drawn = Some(SkullSection {
            section: candidate.section,
            revision: next_static_snapshot_revision(),
            instances: instances.into_iter().map(|(_, item)| item).collect(),
            runs: runs.into(),
        });
        section
    }

    /// The profile of the head at `pos`: only a player head has one.
    fn profile(&self, world: &SkullWorld, pos: [i32; 3], state: u32) -> Option<u64> {
        match self.kind(state) {
            Kind::Skull {
                kind: SkullType::Player,
                ..
            } => (world.profile)(pos),
            _ => None,
        }
    }

    /// The mesh at `pos` if it holds still, with the profile's look for player heads.
    fn still_mesh(
        &self,
        kept: &mut StillSkulls,
        shapes: &BlockEntityShapes,
        scene: &Scene,
        world: &SkullWorld,
        pos: [i32; 3],
        state: u32,
        looks: &mut FxHashMap<u64, SkinLook>,
    ) -> Option<(u32, u32, Option<(u64, SkinLook)>)> {
        if scene.submission_for(state).is_some() {
            return None;
        }
        let kind = self.kind(state);
        match kind {
            // A dragon or piglin head moves while powered, and then stays where it stopped.
            Kind::Skull {
                kind: SkullType::Dragon | SkullType::Piglin,
                powered,
                ..
            } if *powered || (scene.anim)(pos, AnimKind::Skull).skull != (false, 0) => return None,
            // Only a lectern with a book has this kind. Its pose and facing are fixed
            // by the state, unlike the enchanting table's animated copy of the model.
            Kind::Skull { .. } | Kind::Lectern { .. } => {}
            _ => return None,
        }
        let profile = self.profile(world, pos, state);
        if profile.is_some() && world.profiles_every_frame {
            return None;
        }
        let look = match profile {
            Some(profile) => looks
                .entry(profile)
                .or_insert_with(|| skin_look(scene, pos))
                .clone(),
            None => SkinLook::default(),
        };
        let key = (state, look.clone());
        let (first, count) = match kept.meshes.get(&key) {
            Some(mesh) => *mesh,
            None => {
                let mut vertices = Vec::new();
                self.render_one(
                    shapes,
                    scene,
                    pos,
                    kind,
                    Mat4::IDENTITY,
                    0,
                    diffuse_lights(scene.nether),
                    false,
                    true,
                    &mut vertices,
                );
                if vertices.is_empty() {
                    return None;
                }
                if kept.corners.len() + vertices.len() > MAX_CORNERS {
                    kept.full = true;
                    return None;
                }
                let first = kept.corners.len() as u32;
                Arc::make_mut(&mut kept.corners).extend(vertices.iter().map(|v| {
                    let mut corner = SkullCorner::default();
                    corner[..11].copy_from_slice(bytemuck::cast_slice(std::slice::from_ref(v)));
                    corner
                }));
                kept.corners_revision = next_static_snapshot_revision();
                let mesh = (first, vertices.len() as u32);
                kept.meshes.insert(key, mesh);
                mesh
            }
        };
        Some((first, count, profile.map(|profile| (profile, look))))
    }
}
