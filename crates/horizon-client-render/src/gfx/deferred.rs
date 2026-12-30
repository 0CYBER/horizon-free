//! Sections meshed as their visibility alone (`SectionMesh::deferred`): which of
//! them cave culling now reaches, so the game has them meshed in full.
use super::*;
use crate::section_mask::SectionMask;

/// Columns looked at in one frame: at render distance 64 a pass over every
/// column takes 7 frames.
const COLUMNS_PER_FRAME: usize = 2048;

/// One column's deferred sections.
#[derive(Clone, Copy, Default)]
struct Column {
    sections: SectionMask,
    /// Those already handed out as `hidden`.
    counted: SectionMask,
    /// The first graph search that knows all their visibility.
    search: u64,
}

#[derive(Default)]
pub(super) struct Deferred {
    columns: FxHashMap<(i32, i32), Column>,
    /// The current pass's columns still to look at.
    scan: Vec<(i32, i32)>,
    /// The graph generation and camera column the last pass started at.
    passed: Option<(u64, (i32, i32))>,
    /// Sections were added since the last pass started.
    added: bool,
}

impl Deferred {
    /// Whether a finished pass has handed out every section `occlusion` reaches,
    /// and no search is due that could reach more.
    fn settled(&self, occlusion: &occlusion::Occlusion) -> bool {
        self.columns.is_empty()
            || (occlusion.is_current()
                && self.scan.is_empty()
                && !self.added
                && self.passed.is_some_and(|p| p.0 == occlusion.generation()))
    }
    pub(super) fn add(&mut self, (x, sy, z): SectionKey, search: u64) {
        let column = self.columns.entry((x, z)).or_default();
        column.sections.insert(sy as usize);
        column.counted.remove(sy as usize);
        column.search = search;
        self.added = true;
    }
    pub(super) fn remove(&mut self, (x, sy, z): SectionKey) {
        if let Some(column) = self.columns.get_mut(&(x, z)) {
            column.sections.remove(sy as usize);
            if column.sections.is_empty() {
                self.columns.remove(&(x, z));
            }
        }
    }
    pub(super) fn remove_column(&mut self, column: (i32, i32)) {
        self.columns.remove(&column);
    }
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    /// Moves the sections to mesh now into `wake`, and those the graph does not
    /// reach into `hidden`, once each. With `all`, every section wakes. Looks at
    /// `COLUMNS_PER_FRAME` columns at most, and at none unless the graph, the
    /// camera's column or the set changed since the last pass.
    pub(super) fn pass(
        &mut self,
        occlusion: &occlusion::Occlusion,
        camera: (i32, i32),
        all: bool,
        wake: &mut Vec<SectionKey>,
        hidden: &mut Vec<((i32, i32), SectionMask)>,
    ) {
        if self.columns.is_empty() || !(all || occlusion.reach().is_some()) {
            return;
        }
        if self.scan.is_empty() {
            let now = (occlusion.generation(), camera);
            if !all && !self.added && self.passed == Some(now) {
                return;
            }
            self.passed = Some(now);
            self.added = false;
            self.scan.extend(self.columns.keys().copied());
        }
        let landed = occlusion.landed_search();
        let from = self.scan.len().saturating_sub(COLUMNS_PER_FRAME);
        for (x, z) in self.scan.drain(from..) {
            let Some(column) = self.columns.get_mut(&(x, z)) else {
                continue;
            };
            let away = |at: i32, camera: i32| (i64::from(at) - i64::from(camera)).pow(2);
            let near = away(x, camera.0) + away(z, camera.1)
                <= i64::from(crate::streaming::NEAR_CHUNKS).pow(2);
            if !all && !near && column.search > landed {
                continue;
            }
            let mut unreached = SectionMask::EMPTY;
            for i in column.sections.iter() {
                let sy = i as i32;
                // Its neighbours too, so a step of the camera finds them built.
                let reached = all
                    || near
                    || [
                        (x, sy, z),
                        (x - 1, sy, z),
                        (x + 1, sy, z),
                        (x, sy - 1, z),
                        (x, sy + 1, z),
                        (x, sy, z - 1),
                        (x, sy, z + 1),
                    ]
                    .into_iter()
                    .any(|key| occlusion.contains(key));
                if reached {
                    column.sections.remove(i);
                    wake.push((x, sy, z));
                } else if !column.counted.contains(i) {
                    column.counted.insert(i);
                    unreached.insert(i);
                }
            }
            if !unreached.is_empty() {
                hidden.push(((x, z), unreached));
            }
            if column.sections.is_empty() {
                self.columns.remove(&(x, z));
            }
        }
    }
}

/// Shadows and the ray scene take sections outside the cave graph. The water
/// mirror widens the camera's frustum, but draws from the same graph-filtered
/// lists (`Frusta` in the section walk). Its separate phase 2 skips the camera's
/// depth test, which comes after that walk.
fn pack_draws_hidden(caps: Option<external::Capabilities>) -> bool {
    caps.is_none_or(|c| c.shadow || c.ray_scene || c.ray_looks)
}

impl Renderer {
    /// Whether something drawn or read now takes sections without asking the
    /// cave culling graph: a shader pack's independent passes
    /// (`pack_draws_hidden`), mesh shader
    /// terrain (it culls every meshlet it holds itself), ray tracing, world
    /// views (portals, cameras), scene captures, frame export. Not a panorama's
    /// faces, drawn as a world view: they look from the player's own eye, which
    /// sees nothing the graph doesn't reach.
    pub fn draws_hidden_sections(&self) -> bool {
        self.external.is_some() && pack_draws_hidden(self.executor)
            || self.mesh_terrain.is_some()
            || self.pack_post.as_ref().is_some_and(|(_, p)| p.is_some())
            || self.ray_looks()
            || self.ray_scene.is_some()
            || (self.world_views.sections.any_view() && !self.cube.drawing())
            || self.capture_copies.is_some()
            || self.frame_export.is_some()
    }
    /// Whether no deferred section still has to be taken for the last camera
    /// (`take_reached_sections`).
    pub fn deferred_sections_settled(&self) -> bool {
        self.deferred_sections.settled(&self.occlusion)
    }
    /// The deferred sections to mesh in full now: those cave culling reaches,
    /// or neighbours one it reaches, or near `camera`; with `all`, every one.
    /// The rest count as meshed for far terrain, having nothing to draw.
    pub fn take_reached_sections(&mut self, camera: DVec3, all: bool) -> Vec<SectionKey> {
        let column = (
            (camera.x.floor() as i32) >> 4,
            (camera.z.floor() as i32) >> 4,
        );
        let (mut wake, mut hidden) = (Vec::new(), Vec::new());
        self.deferred_sections
            .pass(&self.occlusion, column, all, &mut wake, &mut hidden);
        for ((x, z), sections) in hidden {
            for sy in sections.iter() {
                self.set_detail((x, sy as i32, z), true);
            }
        }
        wake
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera shut in its own section (its six neighbours connect nothing),
    /// and a deferred section twelve chunks east.
    const FAR: SectionKey = (12, 1, 0);
    const EYE: DVec3 = DVec3::new(8.0, 24.0, 8.0);
    const WALLS: [SectionKey; 6] = [
        (1, 1, 0),
        (-1, 1, 0),
        (0, 2, 0),
        (0, 0, 0),
        (0, 1, 1),
        (0, 1, -1),
    ];

    fn shut_in() -> (occlusion::Occlusion, Deferred) {
        let mut occlusion = occlusion::Occlusion::new(0, 4);
        for key in WALLS {
            occlusion.set(key, 0);
        }
        let mut deferred = Deferred::default();
        deferred.add(FAR, occlusion.search_with_edits());
        occlusion.settle(EYE, 16);
        (occlusion, deferred)
    }

    fn pass(
        deferred: &mut Deferred,
        occlusion: &occlusion::Occlusion,
        all: bool,
    ) -> (Vec<SectionKey>, Vec<((i32, i32), SectionMask)>) {
        let (mut wake, mut hidden) = (Vec::new(), Vec::new());
        deferred.pass(occlusion, (0, 0), all, &mut wake, &mut hidden);
        (wake, hidden)
    }

    #[test]
    fn a_water_mirror_keeps_hidden_sections_deferred_until_another_pass_needs_them() {
        use external::Capabilities;
        let wake = |caps| {
            let (occlusion, mut deferred) = shut_in();
            pass(&mut deferred, &occlusion, pack_draws_hidden(caps)).0
        };
        for reflection in [false, true] {
            let material = Capabilities {
                material: true,
                reflection,
                replaces_sky: true,
                tone_curve: true,
                ..Capabilities::default()
            };
            assert!(wake(Some(material)).is_empty());
            for independent in [
                Capabilities {
                    shadow: true,
                    ..material
                },
                Capabilities {
                    ray_scene: true,
                    ..material
                },
                Capabilities {
                    ray_looks: true,
                    ..material
                },
            ] {
                assert_eq!(wake(Some(independent)), [FAR]);
            }
        }
        assert_eq!(wake(None), [FAR]);
    }

    #[test]
    fn a_deferred_section_wakes_once_the_graph_reaches_it() {
        let (mut occlusion, mut deferred) = shut_in();
        assert!(pass(&mut deferred, &occlusion, false).0.is_empty());
        assert!(deferred.settled(&occlusion));
        occlusion.set((1, 1, 0), crate::mesher::ALL_VISIBLE);
        assert!(!deferred.settled(&occlusion), "a search is due");
        occlusion.settle(EYE, 16);
        assert!(!deferred.settled(&occlusion), "a pass is due");
        assert_eq!(pass(&mut deferred, &occlusion, false).0, [FAR]);
        assert!(deferred.settled(&occlusion));
        assert!(pass(&mut deferred, &occlusion, true).0.is_empty());
    }

    #[test]
    fn an_unreached_section_counts_as_meshed_only_once_a_search_knows_it() {
        let (mut occlusion, mut deferred) = shut_in();
        assert_eq!(
            pass(&mut deferred, &occlusion, false).1,
            [((12, 0), SectionMask::single(1))]
        );
        // A later search that still does not reach it has nothing new to say.
        occlusion.set((0, 1, 1), 1);
        occlusion.settle(EYE, 16);
        assert_eq!(pass(&mut deferred, &occlusion, false), (vec![], vec![]));
        // Its visibility changes: the finished search says nothing about it.
        occlusion.set(FAR, 0);
        deferred.add(FAR, occlusion.search_with_edits());
        assert_eq!(pass(&mut deferred, &occlusion, false), (vec![], vec![]));
        occlusion.settle(EYE, 16);
        assert_eq!(pass(&mut deferred, &occlusion, false).1.len(), 1);
    }

    #[test]
    fn without_cave_culling_every_deferred_section_wakes() {
        let (occlusion, mut deferred) = shut_in();
        assert_eq!(pass(&mut deferred, &occlusion, true).0, [FAR]);
    }
}
