use super::*;

pub(super) const CHEST_MODELS: [&str; 7] = [
    "chest",
    "double_chest_left",
    "double_chest_right",
    "trapped_chest",
    "trapped_chest_left",
    "trapped_chest_right",
    "ender_chest",
];
impl BlockEntityShapes {
    pub(super) fn new(
        models: HashMap<&'static str, ModelPart>,
        textures: HashMap<&'static str, String>,
    ) -> Self {
        let closed_chests = CHEST_MODELS
            .iter()
            .filter_map(|key| Some((*key, closed_chest(models.get(key)?))))
            .collect();
        let closed_shulkers = models.get("shulker_box").map(closed_shulker);
        Self {
            models,
            closed_chests,
            closed_shulkers,
            textures,
        }
    }
    /// The texture model `key` draws with: its `.jem`'s when the atlas has it, else `vanilla`.
    pub(super) fn texture<'a>(
        &'a self,
        key: &str,
        vanilla: &'a str,
        sprites: &HashMap<String, Rect>,
    ) -> &'a str {
        match self.textures.get(key) {
            Some(texture) if sprites.contains_key(texture) => texture,
            _ => vanilla,
        }
    }
}
/// A chest model with its lid closed, for each dimension lighting and horizontal facing, its UVs
/// over the whole texture.
pub(super) fn closed_chest(model: &ModelPart) -> [[Vec<Vertex>; 4]; 2] {
    [false, true].map(|nether| {
        [0.0f32, 90.0, 180.0, 270.0].map(|y_rot| {
            let mut vertices = Vec::new();
            draw_part(
                model,
                "root",
                around(
                    Mat4::from_rotation_y((-y_rot).to_radians()),
                    Vec3::new(0.5, 0.0, 0.5),
                ),
                &|name, p| {
                    if name == "lid" || name == "lock" {
                        p[3] = crate::block_entity_anim::chest_lid_x_rot(0.0);
                    }
                },
                Paint {
                    sprite: Rect {
                        u0: 0.0,
                        v0: 0.0,
                        u1: 1.0,
                        v1: 1.0,
                        w: 16,
                        h: 16,
                    },
                    tint: 0xFFFFFF,
                    light: 0,
                    lights: diffuse_lights(nether),
                    glow: None,
                },
                &mut vertices,
            );
            vertices
        })
    })
}
pub(super) const SHULKER_FACINGS: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

#[inline]
pub(super) fn shulker_facing_index(facing: &str) -> usize {
    match facing {
        "down" => 0,
        "north" => 2,
        "south" => 3,
        "west" => 4,
        "east" => 5,
        _ => 1,
    }
}

/// A shulker box model with its lid closed (`progress == 0.0`), for each
/// dimension lighting and facing, its UVs over the whole texture.
pub(super) fn closed_shulker(model: &ModelPart) -> [[Vec<Vertex>; 6]; 2] {
    [false, true].map(|nether| {
        SHULKER_FACINGS.map(|facing| {
            let mut vertices = Vec::new();
            let m = Mat4::from_translation(Vec3::splat(0.5))
                * Mat4::from_scale(Vec3::splat(0.9995))
                * Mat4::from_quat(direction_rotation(facing))
                * Mat4::from_scale(Vec3::new(1.0, -1.0, -1.0))
                * Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
            draw_part(
                model,
                "root",
                m,
                &|name, p| {
                    if name == "lid" {
                        p[0] = 0.0;
                        p[1] = 24.0;
                        p[2] = 0.0;
                        p[4] = 0.0;
                    }
                },
                Paint {
                    sprite: Rect {
                        u0: 0.0,
                        v0: 0.0,
                        u1: 1.0,
                        v1: 1.0,
                        w: 16,
                        h: 16,
                    },
                    tint: 0xFFFFFF,
                    light: 0,
                    lights: diffuse_lights(nether),
                    glow: None,
                },
                &mut vertices,
            );
            vertices
        })
    })
}
impl SignTexts {
    pub(super) fn sweep(&mut self, now: i64) {
        if (now - self.swept).abs() >= SIGN_TEXT_KEEP {
            self.swept = now;
            self.signs
                .retain(|_, e| (now - SIGN_TEXT_KEEP..=now).contains(&e.used));
        }
    }
}
#[derive(Default)]
pub(super) struct RenderCacheResult {
    pub(super) visible_sections: Vec<[i32; 3]>,
    pub(super) stats: StaticCacheFrameStats,
}
/// Sign boards and beds are block models in the terrain mesh; only sign text is cached here.
pub(super) fn static_candidate(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Chest { .. }
            | Kind::Shulker { .. }
            | Kind::Bell
            | Kind::Banner { .. }
            | Kind::DecoratedPot { .. }
            | Kind::CopperGolem { .. }
            | Kind::Sign { .. }
    )
}

impl StaticGeometry {
    pub(super) fn mark_section_dirty(&mut self, section: [i32; 3]) {
        let geometry = self.section_geometry.entry(section).or_default();
        if !geometry.dirty {
            geometry.dirty = true;
            self.dirty_sections.push(section);
        }
        self.published_dirty = true;
    }

    pub(super) fn reconcile_sections(
        &mut self,
        revision: &dyn Fn([i32; 3]) -> Option<StaticSectionRevision>,
    ) {
        let cached = self.sections.keys().copied().collect::<Vec<_>>();
        for section in cached {
            let current = revision(section);
            let membership_changed = self
                .sections
                .get(&section)
                .and_then(|entries| entries.first())
                .is_some_and(|(_, entry)| {
                    current.is_none_or(|current| {
                        current.block_entities != entry.section_revision.block_entities
                    })
                });
            if membership_changed {
                if let Some(entries) = self.sections.remove(&section) {
                    self.len = self.len.saturating_sub(entries.len());
                }
                self.section_geometry.remove(&section);
                self.published_dirty = true;
            }
        }
    }

    pub(super) fn sweep(&mut self, now: i64) {
        if (now - self.swept).abs() >= SIGN_TEXT_KEEP {
            self.swept = now;
            let before = self.len;
            let mut emptied = Vec::new();
            let mut changed = Vec::new();
            self.sections.retain(|section, entries| {
                let old_len = entries.len();
                entries.retain(|(_, entry)| (now - SIGN_TEXT_KEEP..=now).contains(&entry.used));
                if entries.len() != old_len {
                    changed.push(*section);
                }
                if entries.is_empty() {
                    emptied.push(*section);
                }
                !entries.is_empty()
            });
            for section in changed {
                self.mark_section_dirty(section);
            }
            for section in emptied {
                self.section_geometry.remove(&section);
            }
            self.len = self.sections.values().map(Vec::len).sum();
            self.published_dirty |= self.len != before;
        }
    }

    pub(super) fn snapshot(
        &mut self,
        min_y: i32,
        mut visible_sections: Vec<[i32; 3]>,
    ) -> (
        Arc<[StaticSectionSnapshot]>,
        Vec<[i32; 3]>,
        StaticCacheFrameStats,
    ) {
        visible_sections.sort_unstable();
        visible_sections.dedup();
        self.visible_sections = visible_sections;

        let mut rebuilt = 0;
        let mut bytes_built = 0;
        for section in std::mem::take(&mut self.dirty_sections) {
            let Some(entries) = self.sections.get(&section) else {
                continue;
            };
            let Some(geometry) = self.section_geometry.get_mut(&section) else {
                continue;
            };
            if !geometry.dirty {
                continue;
            }
            let mut vertices = Vec::new();
            for &(local, ref entry) in entries {
                let block_offset = Vec3::new(
                    f32::from(local & 15),
                    f32::from((local >> 8) & 15),
                    f32::from((local >> 4) & 15),
                );
                append_translated(&mut vertices, &entry.vertices, block_offset);
            }
            bytes_built += (vertices.len() * std::mem::size_of::<Vertex>()) as u64;
            rebuilt += 1;
            geometry.vertices = vertices.into();
            geometry.blended = entries.iter().any(|(_, entry)| {
                let still_banner = entry.key.pose[1] != 0;
                (entry.sign.is_some() || still_banner) && !entry.vertices.is_empty()
            });
            geometry.entities = entries
                .iter()
                .filter(|(_, entry)| !entry.vertices.is_empty())
                .count() as u32;
            self.next_section_revision = next_static_snapshot_revision();
            geometry.revision = self.next_section_revision;
            geometry.dirty = false;
            self.published_dirty = true;
        }
        // Revision 0: a new or invalidated cache, which replaces what was uploaded before.
        if self.published_dirty || self.published_revision == 0 {
            let mut published = self
                .section_geometry
                .iter()
                .filter(|(_, geometry)| !geometry.vertices.is_empty())
                .map(|(&section, geometry)| StaticSectionSnapshot {
                    section,
                    origin: [section[0] * 16, min_y + section[1] * 16, section[2] * 16],
                    revision: geometry.revision,
                    entities: geometry.entities,
                    vertices: geometry.vertices.clone(),
                    blended: geometry.blended,
                })
                .collect::<Vec<_>>();
            published.sort_unstable_by_key(|snapshot| snapshot.section);
            self.published = published.into();
            self.published_revision = next_static_snapshot_revision();
            self.published_dirty = false;
        }
        self.snapshot_rebuilds += rebuilt;
        self.snapshot_bytes_built += bytes_built;
        let stats = StaticCacheFrameStats {
            snapshot_rebuilds: rebuilt,
            snapshot_bytes_built: bytes_built,
            snapshot_revision: self.published_revision,
            ..Default::default()
        };
        (
            self.published.clone(),
            std::mem::take(&mut self.visible_sections),
            stats,
        )
    }
}
pub(super) fn sprite_rect_key(scene: &Scene, texture: &str) -> Option<[u32; 6]> {
    scene.sprites.get(texture).copied().map(|sprite| {
        [
            sprite.u0.to_bits(),
            sprite.v0.to_bits(),
            sprite.u1.to_bits(),
            sprite.v1.to_bits(),
            sprite.w,
            sprite.h,
        ]
    })
}

pub(super) fn camera_relative(pos: [i32; 3], camera: DVec3) -> Vec3 {
    (DVec3::from_array(pos.map(f64::from)) - camera).as_vec3()
}

pub(super) fn append_translated(out: &mut Vec<Vertex>, vertices: &[Vertex], offset: Vec3) {
    out.extend(vertices.iter().map(|v| Vertex {
        pos: (Vec3::from_array(v.pos) + offset).to_array(),
        ..*v
    }));
}

#[inline]
pub(super) fn static_section(pos: [i32; 3], min_y: i32) -> [i32; 3] {
    [pos[0] >> 4, (pos[1] - min_y) >> 4, pos[2] >> 4]
}
#[inline]
pub(super) fn static_local_index(pos: [i32; 3], min_y: i32) -> u16 {
    ((((pos[1] - min_y) & 15) << 8) | ((pos[2] & 15) << 4) | (pos[0] & 15)) as u16
}
/// Game ticks a sign's text is kept after it was last drawn.
pub(super) const SIGN_TEXT_KEEP: i64 = 100;
/// Bound retained static model geometry when a player has visited many
/// block-entity positions in the last few seconds.
pub(super) const STATIC_GEOMETRY_MAX_ENTRIES: usize = 4096;
pub(super) fn next_static_snapshot_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
