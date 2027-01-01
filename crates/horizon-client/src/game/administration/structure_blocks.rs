//! Structure blocks on the server: `StructureBlockEntity`'s save, load and
//! scan, the `StructureTemplateManager` they go through (templates kept in
//! memory, written to `<world>/generated/<namespace>/structures/<path>.nbt`),
//! `StructureBlock.neighborChanged` and `handleSetStructureBlock`.
use super::Game;
use horizon_client::{
    containers::BlockEntity,
    entity_nbt::TemplateOrder,
    gizmos::{Gizmos, InvisibleBlock},
    save,
    structure_block::{
        self, RenderMode, SCAN_CORNER_BLOCKS_RANGE, StructureBlock, StructureMode, UpdateType,
    },
    text::Text,
};
use horizon_core::position::BlockPos;
use horizon_protocol::packets::play;
use std::{collections::HashSet, path::Path, sync::atomic::AtomicBool};
use {
    horizon_core::nbt::{Compound, NamedTag, Tag},
    horizon_world::{
        level::{TemplateSettings, flags},
        worldgen::structure::{
            BlockInfo, EntityInfo, StructureTemplate, save_nbt, template_file::TemplateFile,
        },
    },
};

type Pos = (i32, i32, i32);

/// A template the manager holds: its file's tree and the author `setAuthor`
/// gave it (the file does not keep one, so a loaded template's is `?`).
#[derive(Clone)]
pub(super) struct TemplateEntry {
    pub(super) tag: Tag,
    pub(super) author: String,
    order: TemplateOrder,
}

/// `StructureTemplate.size` of a template's tree.
pub(super) fn template_size(tag: &Tag) -> [i32; 3] {
    let mut size = [0; 3];
    if let Some(Tag::List(values)) = tag.get("size") {
        for (slot, value) in size.iter_mut().zip(values) {
            if let Tag::Int(v) = value {
                *slot = *v;
            }
        }
    }
    size
}

/// `FileUtil.isPathPortable`-like check of the path under `structures/`: no
/// empty, `.` or `..` segments.
fn portable_path(path: &str) -> bool {
    path.split('/')
        .all(|s| !s.is_empty() && s != "." && s != "..")
}

/// Writes `template` as `name`'s file in the world at `world_root`, whole or not at all: a crash or
/// a full disk leaves the structure that was saved there before, and so does a region's game that
/// is `abandoned` when it last looks, just before the new file takes the old one's place. Whether
/// the new one is there.
fn write_template_file(
    world_root: &Path,
    name: &str,
    template: &TemplateFile,
    abandoned: Option<&AtomicBool>,
) -> bool {
    let (ns, path) = name.split_once(':').unwrap_or(("minecraft", name));
    if !portable_path(path) || !portable_path(ns) {
        return false;
    }
    let file = world_root
        .join("generated")
        .join(ns)
        .join("structures")
        .join(format!("{path}.nbt"));
    let written = template
        .stored()
        .and_then(|bytes| save::replace_file_fenced(&file, &bytes, abandoned, world_root));
    match written {
        Ok(save::Replaced::Durable) => true,
        Ok(save::Replaced::Unsynced(e)) => {
            log::warn!(
                "Horizon: structure template {name} was saved, but a power cut may still undo it: {}: {e}",
                file.display()
            );
            true
        }
        Ok(save::Replaced::Abandoned) => false,
        Err(e) => {
            log::warn!(
                "Horizon: structure template {name} was not saved: {}: {e}",
                file.display()
            );
            false
        }
    }
}

/// Clamps a `SetStructureBlock`'s `offset` to `[-limit, limit]` and its `size`
/// to `[0, limit]`, mirroring what `apply_set_structure_block` enforces.
/// `limit` is expected to already be floored at `1` (see the `.max(1)` above).
pub(super) fn clamp_structure_block_bounds(
    offset: [i32; 3],
    size: [i32; 3],
    limit: i32,
) -> ([i32; 3], [i32; 3]) {
    (
        offset.map(|v| v.clamp(-limit, limit)),
        size.map(|v| v.clamp(0, limit)),
    )
}

/// `SharedConstants.DEBUG_STRUCTURE_EDIT_MODE`, read the way Horizon reads
/// its other vanilla debug flags (`HORIZON_DISABLE_BLENDING` for
/// `DEBUG_DISABLE_BLENDING`, `HORIZON_DEV_COMMANDS` for `DEBUG_DEV_COMMANDS`):
/// off unless the environment variable is set.
fn debug_structure_edit_mode() -> bool {
    std::env::var_os("HORIZON_DEBUG_STRUCTURE_EDIT_MODE").is_some()
}

/// The inclusive corners of `BlockPos.betweenClosed(mutable, mutable.offset(size))`
/// for `StructureBlockEntity.placeStructure`'s debug fill: both corners are
/// in the box, so a structure of `size` fills `size + 1` cells per axis.
fn debug_structure_fill_range(origin: [i32; 3], size: [i32; 3]) -> ([i32; 3], [i32; 3]) {
    let mut lo = origin;
    let mut hi = origin;
    for i in 0..3 {
        // `betweenClosed` walks from the lesser corner to the greater, so a
        // negative size swaps the corners rather than filling nothing.
        // `wrapping_add` mirrors vanilla's int `offset` overflow.
        let end = origin[i].wrapping_add(size[i]);
        lo[i] = origin[i].min(end);
        hi[i] = origin[i].max(end);
    }
    (lo, hi)
}

/// The writable part of a debug fill box: the y range (`[min_y, max_y)`
/// clamped) and, per z row in ascending order, the merged x intervals of
/// the loaded chunk columns on that row. Filling y outer, then these rows,
/// then each row's x intervals walks the writable cells in exactly
/// `BlockPos.betweenClosed`'s y/z/x order. `Level.setBlock` rejects cells
/// outside the valid bounds (`-30,000,000..30,000,000` in x/z,
/// `[min_y, max_y)` in y) and cells in unloaded chunks, so walking those
/// cells would only repeat no-op rejections — a crafted template size of
/// e.g. `[1024, 1024, 1024]` would otherwise cost a billion synchronous
/// calls. Only writable cells are returned, intersected with the loaded
/// chunk columns of `loaded_chunks`.
fn debug_structure_fill_rows(
    lo: [i32; 3],
    hi: [i32; 3],
    min_y: i32,
    max_y: i32,
    loaded_chunks: &[(i32, i32)],
) -> (i32, i32, Vec<(i32, Vec<(i32, i32)>)>) {
    let y_lo = lo[1].max(min_y);
    let y_hi = hi[1].min(max_y.saturating_sub(1));
    if y_lo > y_hi {
        return (y_lo, y_hi, Vec::new());
    }
    // `Level.isInValidBounds`: x/z in `-30,000,000..30,000,000` (the low
    // end is inclusive, the high end exclusive).
    let x_lo = lo[0].max(-30_000_000);
    let x_hi = hi[0].min(29_999_999);
    let z_lo = lo[2].max(-30_000_000);
    let z_hi = hi[2].min(29_999_999);
    if x_lo > x_hi || z_lo > z_hi {
        return (y_lo, y_hi, Vec::new());
    }
    let mut by_row: std::collections::BTreeMap<i32, Vec<i32>> = std::collections::BTreeMap::new();
    for &(cx, cz) in loaded_chunks {
        if (cx << 4) <= x_hi
            && (cx << 4).saturating_add(15) >= x_lo
            && (cz << 4) <= z_hi
            && (cz << 4).saturating_add(15) >= z_lo
        {
            by_row.entry(cz).or_default().push(cx);
        }
    }
    let mut rows = Vec::new();
    for (cz, mut cxs) in by_row {
        cxs.sort_unstable();
        cxs.dedup();
        let mut intervals: Vec<(i32, i32)> = Vec::new();
        for cx in cxs {
            let ix_lo = (cx << 4).max(x_lo);
            let ix_hi = (cx << 4).saturating_add(15).min(x_hi);
            match intervals.last_mut() {
                Some(last) if ix_lo <= last.1.saturating_add(1) => {
                    last.1 = last.1.max(ix_hi);
                }
                _ => intervals.push((ix_lo, ix_hi)),
            }
        }
        let row_lo = (cz << 4).max(z_lo);
        let row_hi = (cz << 4).saturating_add(15).min(z_hi);
        for z in row_lo..=row_hi {
            rows.push((z, intervals.clone()));
        }
    }
    (y_lo, y_hi, rows)
}

impl Game<'_> {
    /// `BlockEntityWithBoundingBoxRenderer`: for a player who may use game
    /// master blocks (or a spectator), each structure block's box and, with
    /// Show Invisible Blocks on, a marker for every barrier, light, structure
    /// void and air block in it. Blocks beyond `getViewDistance` (96) are
    /// not drawn.
    pub(super) fn bounding_box_gizmos(&self, camera: [f64; 3], g: &mut Gizmos) {
        let game_master = self.can_use_game_master_blocks() || self.spectator();
        let facts = self.res.facts();
        for (pos, entity) in self.world.block_entities.boxes() {
            if !self.block_entity_column_lit(pos.0, pos.2) {
                continue;
            }
            let centre = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
            let dist: f64 = (0..3).map(|i| (centre[i] - camera[i]).powi(2)).sum();
            let block = [pos.0, pos.1, pos.2];
            let (mode, area) = match entity {
                BlockEntity::StructureBlock(b) if game_master && dist < 96.0 * 96.0 => {
                    (b.render_mode(), b.renderable_box())
                }
                BlockEntity::TestInstanceBlock(b) => {
                    if !game_master || dist >= 96.0 * 96.0 {
                        continue;
                    }
                    // TestInstanceBlockEntity.renderMode: BOX.
                    let padding = self.test_holder_padding(*pos);
                    let (offset, size) = b.renderable_box(padding, self.test_rotation(*pos));
                    (
                        RenderMode::Box,
                        horizon_client::structure_block::RenderableBox { offset, size },
                    )
                }
                _ => continue,
            };
            if mode == RenderMode::None {
                continue;
            }
            let invisible = (mode == RenderMode::BoxAndInvisibleBlocks).then(|| {
                let [sx, sy, sz] = area.size;
                let mut cells = vec![None; (sx.max(0) * sy.max(0) * sz.max(0)) as usize];
                for x in 0..sx {
                    for y in 0..sy {
                        for z in 0..sz {
                            let at = [0, 1, 2].map(|i| block[i] + area.offset[i] + [x, y, z][i]);
                            let state = self.world.block(at[0], at[1], at[2]);
                            let kind = if facts.is_air(state) {
                                Some(InvisibleBlock::Air)
                            } else {
                                match &*facts.get(state).name {
                                    "minecraft:structure_void" => {
                                        Some(InvisibleBlock::StructureVoid)
                                    }
                                    "minecraft:barrier" => Some(InvisibleBlock::Barrier),
                                    "minecraft:light" => Some(InvisibleBlock::Light),
                                    _ => None,
                                }
                            };
                            cells[(z * sx * sy + y * sx + x) as usize] = kind;
                        }
                    }
                }
                cells
            });
            g.bounding_box(block, area.offset, area.size, invisible.as_deref());
        }
    }

    fn structure_block_at(&self, pos: Pos) -> Option<&StructureBlock> {
        match self.world.block_entities.get(&pos)? {
            BlockEntity::StructureBlock(b) => Some(b),
            _ => None,
        }
    }
    fn structure_block_mut(&mut self, pos: Pos) -> Option<&mut StructureBlock> {
        match self.world.block_entities.get_mut(&pos)? {
            BlockEntity::StructureBlock(b) => Some(b),
            _ => None,
        }
    }

    /// `StructureBlock.setPlacedBy`: the placing player is the author.
    pub(super) fn structure_block_placed(&mut self, pos: Pos) {
        let author = self
            .lan_acting_name
            .clone()
            .unwrap_or_else(|| self.options.player_name());
        if let Some(b) = self.structure_block_mut(pos) {
            b.author = author;
        }
    }

    /// `StructureTemplateManager.get`: the cache (misses included), else the
    /// world's saved structures, else the game's own.
    pub(super) fn template_entry(&mut self, name: &str) -> Option<TemplateEntry> {
        self.cached_template(name).cloned()
    }

    /// [`template_entry`](Self::template_entry) without copying it out of the cache.
    pub(super) fn cached_template(&mut self, name: &str) -> Option<&TemplateEntry> {
        if self.regions.worker && self.fns.refresh_resources(&self.regions.global) {
            self.structure_templates.clear();
        }
        if !self.structure_templates.contains_key(name) {
            let loaded = self
                .read_template_tag(name)
                .map(|(tag, entities)| TemplateEntry {
                    order: TemplateOrder::loaded(&tag, &entities),
                    tag,
                    author: "?".to_owned(),
                });
            self.structure_templates.insert(name.to_owned(), loaded);
        }
        self.structure_templates.get(name)?.as_ref()
    }

    /// `StructureTemplateManager.save`: the file under the world's
    /// `generated` folder.
    fn write_template(&self, name: &str, template: &TemplateFile) -> bool {
        write_template_file(
            &self.world_root,
            name,
            template,
            self.regions.abandoned.as_deref(),
        )
    }

    /// `StructureTemplate.fillFromWorld` for a box at `origin`: every block
    /// but structure voids with its block entity's data, and the entities
    /// (never players) in it.
    fn template_from_world(
        &mut self,
        origin: [i32; 3],
        size: [i32; 3],
        include_entities: bool,
        ignore_air: bool,
    ) -> (Tag, TemplateOrder) {
        let registry = &self.pack.assets.registry.clone();
        let void = registry.default_state("minecraft:structure_void");
        let air = ignore_air
            .then(|| registry.default_state("minecraft:air"))
            .flatten();
        let mut blocks = Vec::new();
        for y in 0..size[1] {
            for z in 0..size[2] {
                for x in 0..size[0] {
                    let at = (origin[0] + x, origin[1] + y, origin[2] + z);
                    let state = self.world.block(at.0, at.1, at.2);
                    if Some(state) == void || Some(state) == air {
                        continue;
                    }
                    let nbt = self.world.block_entities.get(&at).map(|entity| {
                        let name = &*self.res.facts().get(state).name;
                        let mut tag = save::block_entity_encode::encode(at, entity, name);
                        Self::write_pending_loot(&self.world, at, name, &mut tag);
                        let Tag::Compound(mut c) = tag else {
                            return Compound::new();
                        };
                        // `saveWithId`: the id, not the position.
                        for key in ["x", "y", "z", "keepPacked"] {
                            c.remove(&key.into());
                        }
                        c
                    });
                    blocks.push(BlockInfo {
                        pos: [x, y, z],
                        state,
                        nbt: nbt.map(Box::new),
                    });
                }
            }
        }
        let mut order = TemplateOrder::default();
        let entities = if include_entities {
            self.with_save_index(|game| game.template_entities(origin, size, &mut order))
        } else {
            Vec::new()
        };
        let transforms = self.state_transforms().expect("structure block table");
        let tag = save_nbt(
            registry,
            transforms,
            size,
            blocks,
            &entities,
            horizon_world::WORLD_DATA_VERSION,
        );
        (tag, order)
    }

    /// `StructureTemplate.fillEntityList`: the entities inside the box, at
    /// positions relative to its minimum corner.
    fn template_entities(
        &mut self,
        origin: [i32; 3],
        size: [i32; 3],
        order: &mut TemplateOrder,
    ) -> Vec<EntityInfo> {
        use horizon_core::geometry::{Aabb, Vec3};

        let min = origin.map(f64::from);
        let max = [0, 1, 2].map(|i| min[i] + f64::from(size[i]));
        // Entities are kept by stored chunk; the box's position filter below stays as it was.
        let alias = self.world.chunks.alias().clone();
        let chunks: HashSet<(i32, i32)> = (origin[0] >> 4..=(origin[0] + size[0] - 1) >> 4)
            .flat_map(|cx| {
                (origin[2] >> 4..=(origin[2] + size[2] - 1) >> 4).map(move |cz| (cx, cz))
            })
            .map(|(cx, cz)| alias.chunk(cx, cz))
            .collect();
        let mut actors = Vec::new();
        let mut records = self.entity_chunks(&chunks, false);
        // The chunk writer already orders the sections within each chunk.
        // Visit the chunks themselves in EntitySectionStorage order.
        records.sort_by_key(|&((x, z), _)| (x, z as u32 & 0x3F_FFFF));
        for (_, tags) in records {
            for tag in tags {
                let Some(Tag::List(pos)) = tag.get("Pos") else {
                    continue;
                };
                let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = pos.as_slice() else {
                    continue;
                };
                let at = [*x, *y, *z].map(f64::from_bits);
                if (0..3).any(|i| at[i] < min[i] || at[i] >= max[i]) {
                    continue;
                }
                // The UUID is part of the template. placed_entity removes
                // it from the placement copy so each spawn gets a new one.
                actors.push((None, at, tag));
            }
        }
        // Entity.save returns false for a rider. fillEntityList still adds
        // its empty output, independently of the vehicle's nested record.
        let roots = actors.len();
        let index = self.save_index();
        let riders = index.into_iter().flat_map(|i| i.rider_ids()).chain(
            self.resident_entities
                .general
                .rows
                .iter()
                .filter_map(|row| row.mount.map(|_| row.id)),
        );
        let point = |[x, y, z]: [f64; 3]| Vec3::new(x, y, z);
        let area = Aabb::new(point(min), point(max));
        let mut seen = HashSet::new();
        for id in riders {
            if seen.insert(id)
                && self.save_vehicle_of(id).is_some()
                && let Some(target) = self.level_entity(id as i32)
                && !matches!(
                    target,
                    super::commands::Target::Player | super::commands::Target::Guest(_)
                )
                && let Some(at) = self.target_position(target)
                && self.selector_target_bounds(target).map_or_else(
                    || (0..3).all(|i| min[i] <= at[i] && at[i] < max[i]),
                    |bounds| area.intersects(bounds),
                )
            {
                actors.push((Some(id), at, Tag::Compound(Compound::new())));
            }
        }
        if actors.len() > roots {
            // EntitySectionStorage visits sections in packed order and the
            // entities within each in admission order, riders included.
            for (id, _, tag) in &mut actors[..roots] {
                *id = horizon_client::entity_nbt::uuid(tag).and_then(|uuid| {
                    // Encoding can assign a UUID after building the save index.
                    index
                        .and_then(|i| i.only_with_uuid(self, uuid))
                        .or_else(|| {
                            self.resident_entities
                                .table
                                .borrow_mut()
                                .level_uuid_candidate(self.dim.key(), uuid, None)
                                .map(|id| id.get())
                        })
                });
            }
            let admission = self.resident_entities.table.get_mut().admission_order();
            // Sort the slots to locate the riders. Fill the root slots in
            // chunk-writer order: items and orbs can enter a section in a
            // different order from their original admission to the level.
            let mut slots: Vec<_> = (0..actors.len()).collect();
            slots.sort_by_cached_key(|&i| {
                let (id, at, _) = actors[i];
                (
                    super::entity_sections::section_order(point(at)),
                    id.and_then(&admission),
                    id,
                )
            });
            let mut next_root = 0;
            actors = slots
                .into_iter()
                .map(|slot| {
                    let index = if slot < roots {
                        let i = next_root;
                        next_root += 1;
                        i
                    } else {
                        slot
                    };
                    std::mem::replace(&mut actors[index], (None, [0.; 3], Tag::End))
                })
                .collect();
        }
        let data = self.persist.custom_snapshot();
        actors
            .into_iter()
            .map(|(_, at, tag)| {
                order.capture(&tag, &data);
                let Tag::Compound(nbt) = tag else {
                    unreachable!()
                };
                let pos = [0, 1, 2].map(|i| at[i] - min[i]);
                EntityInfo {
                    pos,
                    block_pos: pos.map(|v| v.floor() as i32),
                    nbt,
                }
            })
            .collect()
    }

    /// `StructureBlockEntity.saveStructure(boolean)`: the template under the
    /// block's name takes the area, and is written when `to_disk`.
    fn save_structure(&mut self, pos: Pos, to_disk: bool) -> bool {
        let Some(b) = self.structure_block_at(pos).cloned() else {
            return false;
        };
        let Some(name) = b.name.clone() else {
            return false;
        };
        let origin = [pos.0 + b.pos[0], pos.1 + b.pos[1], pos.2 + b.pos[2]];
        self.save_structure_area(
            &name,
            origin,
            b.size,
            b.ignore_entities,
            &b.author,
            to_disk,
            false,
        )
    }

    /// The static `StructureBlockEntity.saveStructure`: `getOrCreate`, then
    /// `fillFromWorld`, which leaves a template alone when a side of the area
    /// is empty; `ignore_air` is `ignoreBlocks = [AIR]`.
    pub(super) fn save_structure_area(
        &mut self,
        name: &str,
        origin: [i32; 3],
        size: [i32; 3],
        ignore_entities: bool,
        author: &str,
        to_disk: bool,
        ignore_air: bool,
    ) -> bool {
        let existing = self.template_entry(name);
        let (tag, order) = if size.iter().all(|s| *s >= 1) {
            self.template_from_world(origin, size, !ignore_entities, ignore_air)
        } else {
            existing.map_or_else(
                || {
                    let transforms = self.state_transforms().expect("structure block table");
                    (
                        save_nbt(
                            &self.pack.assets.registry,
                            transforms,
                            [0; 3],
                            Vec::new(),
                            &[],
                            horizon_world::WORLD_DATA_VERSION,
                        ),
                        TemplateOrder::default(),
                    )
                },
                |e| (e.tag, e.order),
            )
        };
        // One too large to be read again is not saved, nor kept.
        let named = NamedTag {
            name: "".into(),
            tag,
        };
        let template = match TemplateFile::save_ordered(&named, &order) {
            Ok(template) => template,
            Err(e) => {
                log::warn!("Horizon: structure template {name} was not saved: {e}");
                return false;
            }
        };
        let saved = !to_disk || self.write_template(name, &template);
        self.structure_templates.insert(
            name.to_owned(),
            Some(TemplateEntry {
                tag: named.tag,
                author: author.to_owned(),
                order,
            }),
        );
        saved
    }

    /// `StructureBlockEntity.loadStructureInfo(template)`.
    fn load_structure_info(&mut self, pos: Pos, entry: &TemplateEntry) {
        let size = template_size(&entry.tag);
        if let Some(b) = self.structure_block_mut(pos) {
            b.author = entry.author.clone();
            b.size = size;
        }
    }

    /// `StructureBlockEntity.placeStructure(level, template)`.
    fn place_structure(&mut self, pos: Pos, entry: &TemplateEntry) {
        self.load_structure_info(pos, entry);
        let Some(b) = self.structure_block_at(pos).cloned() else {
            return;
        };
        let at = BlockPos::new(pos.0 + b.pos[0], pos.1 + b.pos[1], pos.2 + b.pos[2]);
        if debug_structure_edit_mode() {
            self.debug_fill_structure_voids(at, b.size);
        }
        let mut settings = load_settings(b.mirror, b.rotation, b.integrity, b.seed, b.strict);
        settings.ignore_entities = b.ignore_entities;
        self.place_template_entry(entry, at, settings, b.mirror, b.rotation);
    }

    /// `StructureBlockEntity.placeStructure` under
    /// `SharedConstants.DEBUG_STRUCTURE_EDIT_MODE`: every supplied position
    /// in `BlockPos.betweenClosed(at, at.offset(size))` becomes the default
    /// structure-void state (flags 2) before the template places over it, so
    /// a structure editor sees the whole extent the template did not fill.
    fn debug_fill_structure_voids(&mut self, at: BlockPos, size: [i32; 3]) {
        let Some(void) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:structure_void")
        else {
            return;
        };
        let (lo, hi) = debug_structure_fill_range([at.x, at.y, at.z], size);
        // Only loaded, in-bounds cells can be written (see
        // `debug_structure_fill_rows`); the rest are `setBlock` no-ops.
        // Walking y, then the rows, then each row's x intervals keeps
        // `betweenClosed`'s order for the writable cells.
        let loaded: Vec<(i32, i32)> = self.world.chunks.keys().copied().collect();
        let (y_lo, y_hi, rows) = debug_structure_fill_rows(
            lo,
            hi,
            self.world.shape.min_y,
            self.world.shape.max_y(),
            &loaded,
        );
        if rows.is_empty() {
            return;
        }
        self.with_level(|behaviours, level, ticks| {
            for y in y_lo..=y_hi {
                for (z, x_intervals) in &rows {
                    for &(x_lo, x_hi) in x_intervals {
                        for x in x_lo..=x_hi {
                            behaviours.set_block(
                                level,
                                ticks,
                                BlockPos::new(x, y, *z),
                                void,
                                flags::UPDATE_CLIENTS,
                            );
                        }
                    }
                }
            }
        });
        let _ = self.process_level_events();
    }

    /// `StructureTemplate.placeInWorld` of a template at `at`: the entities
    /// it brings are spawned and the block entities it loaded sent to the
    /// clients. Returns whether it placed.
    pub(super) fn place_template_entry(
        &mut self,
        entry: &TemplateEntry,
        at: BlockPos,
        settings: TemplateSettings,
        mirror: horizon_world::worldgen::structure::Mirror,
        rotation: horizon_world::worldgen::structure::Rotation,
    ) -> bool {
        let (Some(transforms), registry) = (self.state_transforms(), &self.pack.assets.registry)
        else {
            return false;
        };
        let template = StructureTemplate::from_nbt(&entry.tag, registry, transforms);
        let placed = self.with_level(|behaviours, level, ticks| {
            behaviours.place_template(level, ticks, &template, at, settings)
        });
        let _ = self.process_level_events();
        let Some((placed, entities)) = placed else {
            return false;
        };
        for (entity, data) in entry.order.placed(entities) {
            self.spawn_ordered_entity(entity, data);
        }
        // The block entities the template loaded reach the clients.
        let area = template.bounding_box([at.x, at.y, at.z], rotation, [0; 3], mirror);
        let keys: Vec<Pos> = self
            .world
            .block_entities
            .keys()
            .copied()
            .filter(|k| area.is_inside([k.0, k.1, k.2]))
            .collect();
        for key in keys {
            self.provenance_command_block([key.0, key.1, key.2], false, &[]);
            self.mark_block_entity_updated(key);
        }
        placed
    }

    /// `StructureBlockEntity.placeStructureIfSameSize`.
    fn place_structure_if_same_size(&mut self, pos: Pos) -> bool {
        let Some(b) = self.structure_block_at(pos) else {
            return false;
        };
        let (mode, name, size) = (b.mode, b.name.clone(), b.size);
        let Some(name) = name.filter(|_| mode == StructureMode::Load) else {
            return false;
        };
        let Some(entry) = self.template_entry(&name) else {
            return false;
        };
        if template_size(&entry.tag) == size {
            self.place_structure(pos, &entry);
            true
        } else {
            self.load_structure_info(pos, &entry);
            false
        }
    }

    /// `StructureBlockEntity.isStructureLoadable`.
    fn structure_loadable(&mut self, pos: Pos) -> bool {
        let Some(b) = self.structure_block_at(pos) else {
            return false;
        };
        let (mode, name) = (b.mode, b.name.clone());
        mode == StructureMode::Load && name.is_some_and(|name| self.template_entry(&name).is_some())
    }

    /// `StructureBlockEntity.detectSize`: the box the corner blocks of this
    /// structure's name enclose.
    fn detect_structure_size(&mut self, pos: Pos) -> bool {
        let Some(b) = self.structure_block_at(pos) else {
            return false;
        };
        if b.mode != StructureMode::Save {
            return false;
        }
        let name = b.name.clone();
        let range = SCAN_CORNER_BLOCKS_RANGE;
        let corners: Vec<[i32; 3]> = (&self.world.block_entities)
            .into_iter()
            .filter(|((x, _, z), _)| (x - pos.0).abs() <= range && (z - pos.2).abs() <= range)
            .filter_map(|(k, e)| match e {
                BlockEntity::StructureBlock(c)
                    if c.mode == StructureMode::Corner && c.name == name =>
                {
                    Some([k.0, k.1, k.2])
                }
                _ => None,
            })
            .collect();
        let at = [pos.0, pos.1, pos.2];
        let Some((min, max)) = StructureBlock::enclosing_box(&corners, at) else {
            return false;
        };
        let Some((offset, size)) = StructureBlock::detected(min, max, at) else {
            return false;
        };
        if let Some(b) = self.structure_block_mut(pos) {
            b.pos = offset;
            b.size = size;
        }
        true
    }

    /// `StructureBlockEntity.setMode`: the entity's and the block state's.
    fn set_structure_mode(&mut self, pos: Pos, mode: StructureMode) {
        if let Some(b) = self.structure_block_mut(pos) {
            b.mode = mode;
        }
        self.set_mode_property(pos, "minecraft:structure_block", mode.serialized_name());
    }

    /// The `mode` of the block state at `pos` (if it is `block`), set with
    /// `UPDATE_CLIENTS` and the block entity kept.
    pub(super) fn set_mode_property(&mut self, pos: Pos, block: &str, mode: &str) {
        let registry = &self.pack.assets.registry;
        let current = registry.state(self.world.block(pos.0, pos.1, pos.2));
        let Some(current) = current.filter(|s| s.name == block) else {
            return;
        };
        let mut wanted = current.clone();
        wanted.properties.insert("mode".into(), mode.to_owned());
        if wanted == *current {
            return;
        }
        if let Ok(id) = registry.resolve(&wanted) {
            // The block entity stays through the state change.
            let entity = self.world.block_entities.take(&pos);
            let at = BlockPos::new(pos.0, pos.1, pos.2);
            self.with_level(|b, level, ticks| {
                b.set_block(level, ticks, at, id, flags::UPDATE_CLIENTS)
            });
            if let Some((lease, entity)) = entity {
                self.world.block_entities.put(lease, entity);
            }
            let _ = self.process_level_events();
        }
    }

    /// `StructureBlock.trigger`.
    fn trigger_structure_block(&mut self, pos: Pos) {
        let Some(mode) = self.structure_block_at(pos).map(|b| b.mode) else {
            return;
        };
        match mode {
            StructureMode::Save => {
                self.save_structure(pos, false);
            }
            StructureMode::Load => {
                if let Some(name) = self.structure_block_at(pos).and_then(|b| b.name.clone())
                    && let Some(entry) = self.template_entry(&name)
                {
                    self.place_structure(pos, &entry);
                }
            }
            // `unloadStructure`: the manager forgets it, the next use reads the file.
            StructureMode::Corner => {
                if let Some(name) = self.structure_block_at(pos).and_then(|b| b.name.clone()) {
                    self.structure_templates.remove(&name);
                }
            }
            StructureMode::Data => {}
        }
    }

    /// `StructureBlock.neighborChanged` (the level's neighbour hook): a rising
    /// signal triggers the block once.
    pub(super) fn structure_block_neighbor_changed(&mut self, pos: Pos) {
        if self.structure_block_at(pos).is_none() {
            return;
        }
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        let signal = self.with_level(|b, level, ticks| b.has_neighbor_signal(level, ticks, at));
        let powered = self.structure_block_at(pos).is_some_and(|b| b.powered);
        if signal && !powered {
            if let Some(b) = self.structure_block_mut(pos) {
                b.powered = true;
            }
            self.trigger_structure_block(pos);
        } else if !signal
            && powered
            && let Some(b) = self.structure_block_mut(pos)
        {
            b.powered = false;
        }
    }

    /// `ServerGamePacketListenerImpl.handleSetStructureBlock` for a guest:
    /// only a creative player with game master commands edits the block.
    pub(super) fn lan_set_structure_block(&mut self, conn: u32, p: play::SetStructureBlock) {
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return;
        };
        let allowed = g.abilities.instabuild && g.permission >= 2;
        self.as_guest_messaged(conn, |game| {
            if allowed {
                game.apply_set_structure_block(&p);
            }
        });
    }

    /// What `handleSetStructureBlock` does once the player may edit blocks.
    fn apply_set_structure_block(&mut self, p: &play::SetStructureBlock) {
        let pos = (p.pos[0], p.pos[1], p.pos[2]);
        if self.structure_block_at(pos).is_none() {
            return;
        }
        let (Some(mode), Some(mirror), Some(rotation), Some(update)) = (
            StructureMode::from_ordinal(p.mode),
            structure_block::mirror_from_ordinal(p.mirror),
            structure_block::rotation_from_ordinal(p.rotation),
            UpdateType::from_ordinal(p.update_type),
        ) else {
            return;
        };
        let mut size_limit_override = None;
        self.native_structure_block_size_limit(48, &mut size_limit_override);
        let size_limit = size_limit_override.unwrap_or(48).max(1);
        self.set_structure_mode(pos, mode);
        if let Some(b) = self.structure_block_mut(pos) {
            b.set_structure_name(&p.name);
            let (clamped_offset, clamped_size) =
                clamp_structure_block_bounds(p.offset, p.size, size_limit);
            b.pos = clamped_offset;
            b.size = clamped_size;
            b.mirror = mirror;
            b.rotation = rotation;
            b.metadata = p.data.clone();
            b.ignore_entities = p.ignore_entities;
            b.strict = p.strict;
            b.show_air = p.show_air;
            b.show_bounding_box = p.show_bounding_box;
            b.integrity = p.integrity;
            b.seed = p.seed;
        }
        let message = |key: &str, name: &str| Text::translate(key, &[Text::literal(name)]);
        match self.structure_block_at(pos).and_then(|b| b.name.clone()) {
            Some(name) => match update {
                UpdateType::SaveArea => {
                    let saved = self
                        .structure_block_at(pos)
                        .is_some_and(|b| b.mode == StructureMode::Save)
                        && self.save_structure(pos, true);
                    let key = if saved {
                        "structure_block.save_success"
                    } else {
                        "structure_block.save_failure"
                    };
                    self.system_message(message(key, &name));
                }
                UpdateType::LoadArea => {
                    let key = if !self.structure_loadable(pos) {
                        "structure_block.load_not_found"
                    } else if self.place_structure_if_same_size(pos) {
                        "structure_block.load_success"
                    } else {
                        "structure_block.load_prepare"
                    };
                    self.system_message(message(key, &name));
                }
                UpdateType::ScanArea => {
                    if self.detect_structure_size(pos) {
                        self.system_message(message("structure_block.size_success", &name));
                    } else {
                        self.system_message(Text::translate("structure_block.size_failure", &[]));
                    }
                }
                UpdateType::UpdateData => {}
            },
            None => {
                self.system_message(message("structure_block.invalid_structure_name", &p.name));
            }
        }
        // `setChanged` and `sendBlockUpdated`: the clients get the new data.
        self.mark_block_entity_updated(pos);
    }
}

/// The `StructurePlaceSettings` that `StructureBlockEntity.placeStructure`
/// and `PlaceCommand.placeTemplate` both build: mirror and rotation, the
/// known shape when strict, the integrity and seed that `place_template`
/// turns into `BlockRotProcessor` and `createRandom(seed)`, and the
/// `setBlock` flags `2 | (strict ? 816 : 0)`.
pub(super) fn load_settings(
    mirror: horizon_world::worldgen::structure::Mirror,
    rotation: horizon_world::worldgen::structure::Rotation,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> TemplateSettings {
    TemplateSettings {
        mirror,
        rotation,
        ignore_entities: false,
        known_shape: strict,
        integrity,
        seed: create_seed(seed),
        flags: flags::UPDATE_CLIENTS | if strict { 816 } else { 0 },
    }
}

/// `StructureBlockEntity.createRandom`'s seed: 0 is the clock.
pub(super) fn create_seed(seed: i64) -> i64 {
    if seed == 0 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_millis() as i64)
    } else {
        seed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn template_entity_capture_keeps_uuids_and_places_only_the_root() {
        use horizon_client::{chunk::Chunk, entity_nbt::uuid};
        use horizon_world::worldgen::structure::{Mirror, Rotation};
        use std::sync::Arc;

        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_entity_refs::tests::with_game(|game| {
                crate::game::growth::install_live_features(
                    &game.res,
                    &game.pack,
                    &game.options,
                    &Default::default(),
                );
                game.world_root = game.save.root.clone();
                game.world.chunks.clear();
                for x in 0..3 {
                    game.world
                        .chunks
                        .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
                }
                game.summon_with_nbt(
                    "minecraft:armor_stand",
                    [1.5, 64.0, 2.5],
                    "{UUID:[I;1,1,1,1],data:{q:3,a:4,q:5},Passengers:[\
                        {id:'minecraft:armor_stand',UUID:[I;2,2,2,2],Passengers:[\
                            {id:'minecraft:armor_stand',UUID:[I;3,3,3,3]}]}]}",
                )
                .unwrap();
                game.summon_with_nbt(
                    "minecraft:armor_stand",
                    [1.5, 64.0, 2.5],
                    "{UUID:[I;4,4,4,4],data:{a:4,q:5}}",
                )
                .unwrap();
                assert_eq!(game.armor_stands.len(), 4);
                let name = "test:mounted_stands";
                assert!(game.save_structure_area(
                    name,
                    [0, 64, 0],
                    [8; 3],
                    false,
                    "test",
                    true,
                    true
                ));

                let mut seen = HashSet::from([[1; 4], [2; 4], [3; 4], [4; 4]]);
                let mut placed = Vec::new();
                for x in 1..=2 {
                    if x == 2 {
                        game.structure_templates.clear();
                    }
                    let entry = game.template_entry(name).unwrap();
                    let Some(Tag::List(entries)) = entry.tag.get("entities") else {
                        panic!()
                    };
                    assert_eq!(entries.len(), 4);
                    assert_eq!(uuid(entries[3].get("nbt").unwrap()), Some([4; 4]));
                    let mut tag = entries[0].get("nbt").unwrap();
                    assert_eq!(uuid(tag), Some([1; 4]));
                    for id in 2..=3 {
                        let Some(Tag::List(riders)) = tag.get("Passengers") else {
                            panic!()
                        };
                        assert_eq!(riders.len(), 1);
                        tag = &riders[0];
                        assert_eq!(uuid(tag), Some([id; 4]));
                    }
                    for rider in &entries[1..3] {
                        assert_eq!(rider.get("nbt"), Some(&Tag::Compound(Compound::new())));
                    }

                    assert!(game.place_template_entry(
                        &entry,
                        BlockPos::new(16 * x, 64, 0),
                        load_settings(Mirror::None, Rotation::None, 1.0, 37, false),
                        Mirror::None,
                        Rotation::None,
                    ));
                    assert_eq!(game.armor_stands.len(), 4 + 2 * x as usize);
                    let chunks = game.entity_chunks(&HashSet::from([(x, 0)]), false);
                    let [(_, roots)] = chunks.as_slice() else {
                        panic!()
                    };
                    assert_eq!(roots.len(), 2);
                    for root in roots {
                        let id = uuid(root).unwrap();
                        assert!(seen.insert(id));
                        placed.push(id);
                        assert!(root.get("Passengers").is_none());
                    }
                    let record = NamedTag {
                        name: "".into(),
                        tag: Tag::compound([("Entities", Tag::List(roots.clone()))]),
                    };
                    let mut raw = Vec::new();
                    horizon_client::entity_nbt::write_entity_chunk_with_data(
                        &record,
                        &game.persist.custom_snapshot(),
                        horizon_core::nbt::Limits::default(),
                        &mut raw,
                    )
                    .unwrap();
                    let expected = [
                        b"\x0a\0\x04data\x03\0\x01q\0\0\0\x05\x03\0\x01a\0\0\0\x04\0",
                        b"\x0a\0\x04data\x03\0\x01a\0\0\0\x04\x03\0\x01q\0\0\0\x05\0",
                    ];
                    let [first, second] = expected
                        .map(|word| raw.windows(word.len()).position(|v| v == word).unwrap());
                    assert!(first < second);
                }
                // Recapture the two placed pairs across their chunk boundary.
                let (tag, _) = game.template_from_world([16, 64, 0], [24, 8, 8], true, true);
                let Some(Tag::List(entries)) = tag.get("entities") else {
                    panic!()
                };
                let ids: Vec<_> = entries
                    .iter()
                    .map(|entry| uuid(entry.get("nbt").unwrap()).unwrap())
                    .collect();
                assert_eq!(ids, placed);

                // The stone joined the level first, but entered the dirt's
                // section last. Capturing the riders must not reorder them.
                game.summon_with_nbt(
                    "minecraft:item",
                    [2.5, 63.75, 2.5],
                    "{UUID:[I;5,5,5,5],Item:{id:'minecraft:stone',count:1}}",
                )
                .unwrap();
                game.summon_with_nbt(
                    "minecraft:item",
                    [2.5, 64.5, 2.5],
                    "{UUID:[I;6,6,6,6],Item:{id:'minecraft:dirt',count:1}}",
                )
                .unwrap();
                game.dropped[0].set_position(horizon_core::geometry::Vec3::new(2.5, 64.25, 2.5));
                let (tag, _) = game.template_from_world([0, 64, 0], [8; 3], true, true);
                let Some(Tag::List(entries)) = tag.get("entities") else {
                    panic!()
                };
                let items: Vec<_> = entries
                    .iter()
                    .filter_map(|entry| uuid(entry.get("nbt")?))
                    .filter(|id| matches!(id[0], 5 | 6))
                    .collect();
                assert_eq!(items, [[6; 4], [5; 4]]);
            });
        });
    }

    #[test]
    fn paths_must_stay_under_structures() {
        assert!(portable_path("house/small"));
        assert!(!portable_path("../x"));
        assert!(!portable_path("a//b"));
        assert!(!portable_path("a/./b"));
        assert!(!portable_path(""));
    }

    fn template(width: i32) -> TemplateFile {
        let size = Tag::List(vec![Tag::Int(width), Tag::Int(1), Tag::Int(1)]);
        TemplateFile::save(&NamedTag {
            name: "".into(),
            tag: Tag::compound([("size", size)]),
        })
        .unwrap()
    }

    fn width(file: &Path) -> i32 {
        template_size(&TemplateFile::read(file).unwrap().tag().unwrap())[0]
    }

    /// The file saved before is replaced by a finished new one, never truncated and written over:
    /// its other name still reads the old structure whole. A save that fails leaves it alone.
    #[test]
    fn saving_a_structure_again_never_writes_into_the_saved_file() {
        let world = tempfile::tempdir().unwrap();
        let folder = world.path().join("generated/demo/structures/house");
        let (file, before) = (folder.join("small.nbt"), folder.join("before.nbt"));
        let save =
            |t: &TemplateFile| write_template_file(world.path(), "demo:house/small", t, None);

        assert!(save(&template(1)));
        std::fs::hard_link(&file, &before).unwrap();
        assert!(save(&template(2)));
        assert_eq!(width(&file), 2);
        assert_eq!(width(&before), 1);

        // A folder where the new file is prepared: the save fails.
        std::fs::create_dir(folder.join("small.nbt_new")).unwrap();
        assert!(!save(&template(3)));
        assert_eq!(width(&file), 2);
    }

    /// In a folder that can be written but not listed, the new file takes the old one's place and
    /// then can't be synced: it is saved, and said to be. (Root lists it all the same.)
    #[cfg(unix)]
    #[test]
    fn a_structure_in_place_but_not_synced_counts_as_saved() {
        use std::os::unix::fs::PermissionsExt;
        let live = AtomicBool::new(false);
        for abandoned in [None, Some(&live)] {
            let world = tempfile::tempdir().unwrap();
            let folder = world.path().join("generated/demo/structures");
            std::fs::create_dir_all(&folder).unwrap();
            let mode = |mode| {
                std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
            };
            mode(0o300);
            let saved = write_template_file(world.path(), "demo:small", &template(1), abandoned);
            mode(0o700);
            assert!(saved);
            assert_eq!(width(&folder.join("small.nbt")), 1);
        }
    }

    /// The new file keeps who may read the one it replaces, and one that may not be written stays.
    #[cfg(unix)]
    #[test]
    fn a_saved_structure_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let world = tempfile::tempdir().unwrap();
        let file = world.path().join("generated/demo/structures/small.nbt");
        let live = AtomicBool::new(false);
        let save = |width, abandoned| {
            write_template_file(world.path(), "demo:small", &template(width), abandoned)
        };
        let set = |mode| {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        assert!(save(1, None));
        for (width_now, mode, abandoned) in [(2, 0o600, None), (3, 0o666, Some(&live))] {
            set(mode);
            assert!(save(width_now, abandoned));
            assert_eq!(width(&file), width_now);
            let now = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(now & 0o777, mode);
        }
        set(0o444);
        // Root may write it all the same.
        let writable = std::fs::OpenOptions::new().write(true).open(&file).is_ok();
        assert_eq!(save(4, None), writable);
        assert_eq!(width(&file), if writable { 4 } else { 3 });
    }

    #[test]
    fn template_size_reads_the_size_list() {
        let tag = Tag::compound([(
            "size",
            Tag::List(vec![Tag::Int(3), Tag::Int(4), Tag::Int(5)]),
        )]);
        assert_eq!(template_size(&tag), [3, 4, 5]);
        assert_eq!(
            template_size(&Tag::compound(Vec::<(&str, Tag)>::new())),
            [0; 3]
        );
    }

    #[test]
    fn a_zero_seed_is_the_clock() {
        assert_eq!(create_seed(42), 42);
        assert_ne!(create_seed(0), 0);
    }

    #[test]
    fn template_settings_are_flags_2_and_unknown_shape_unless_strict() {
        use horizon_world::worldgen::structure::{Mirror, Rotation};
        let loose = load_settings(Mirror::LeftRight, Rotation::Clockwise90, 0.5, 7, false);
        assert_eq!(loose.flags, 2);
        assert!(!loose.known_shape);
        assert!(!loose.ignore_entities);
        assert_eq!((loose.integrity, loose.seed), (0.5, 7));
        assert_eq!(
            (loose.mirror, loose.rotation),
            (Mirror::LeftRight, Rotation::Clockwise90)
        );
        let strict = load_settings(Mirror::None, Rotation::None, 1.0, 7, true);
        assert_eq!(strict.flags, 818);
        assert!(strict.known_shape);
    }

    #[test]
    fn clamp_structure_block_bounds_default_and_wide_limits() {
        // Default limit (vanilla 48): offset ±48, size 0..=48.
        let (off, sz) = clamp_structure_block_bounds([-100, 0, 100], [0, 50, -5], 48);
        assert_eq!(off, [-48, 0, 48]);
        assert_eq!(sz, [0, 48, 0]);

        // Wider limit (127, the i8 effective maximum): offset ±127, size 0..=127.
        let (off, sz) = clamp_structure_block_bounds([-200, 60, 200], [130, -10, 127], 127);
        assert_eq!(off, [-127, 60, 127]);
        assert_eq!(sz, [127, 0, 127]);
    }

    #[test]
    fn debug_structure_fill_covers_the_inclusive_box() {
        // `BlockPos.betweenClosed(pos, pos.offset(size))` includes both
        // corners: a 2x4x2 structure fills 3x5x3 cells.
        let (lo, hi) = debug_structure_fill_range([10, 64, -5], [2, 4, 2]);
        assert_eq!(lo, [10, 64, -5]);
        assert_eq!(hi, [12, 68, -3]);
        // A negative size walks the other way; `betweenClosed` swaps corners.
        let (lo, hi) = debug_structure_fill_range([10, 64, -5], [-2, 0, -2]);
        assert_eq!(lo, [8, 64, -7]);
        assert_eq!(hi, [10, 64, -5]);
    }

    #[test]
    fn debug_structure_fill_rows_skip_unloaded_and_out_of_bounds_cells() {
        // Only the loaded columns (0,0), (1,0) and (0,1) intersecting the box
        // are writable; y is clamped to the build height. Rows run z
        // ascending (the `betweenClosed` y/z/x order the fill walks), and
        // adjacent columns on a row merge into one x interval.
        let (y_lo, y_hi, rows) = debug_structure_fill_rows(
            [-5, -70, -5],
            [20, 400, 20],
            -64,
            320,
            &[(1, 0), (0, 1), (0, 0), (5, 5)],
        );
        assert_eq!((y_lo, y_hi), (-64, 319));
        let mut expected: Vec<(i32, Vec<(i32, i32)>)> =
            (0..=15).map(|z| (z, vec![(0, 20)])).collect();
        expected.extend((16..=20).map(|z| (z, vec![(0, 15)])));
        assert_eq!(rows, expected);
        // Nothing loaded, or the box entirely outside the height: no rows
        // (and no billion-cell walk for a huge template size).
        assert!(
            debug_structure_fill_rows([0, 0, 0], [1024, 1024, 1024], -64, 320, &[])
                .2
                .is_empty()
        );
        assert!(
            debug_structure_fill_rows([0, 400, 0], [10, 500, 10], -64, 320, &[(0, 0)])
                .2
                .is_empty()
        );
        // A chunk beyond the ±30,000,000 valid x/z bounds writes nothing.
        assert!(
            debug_structure_fill_rows(
                [31_999_984, 0, 0],
                [32_000_100, 10, 10],
                -64,
                320,
                &[(2_000_000, 0)],
            )
            .2
            .is_empty()
        );
        // Both valid-boundary coordinates are writable: `-30,000,000` is
        // inclusive and `29,999,999` is the last valid coordinate.
        let (_, _, rows) = debug_structure_fill_rows(
            [-30_000_005, 0, -30_000_005],
            [-29_999_995, 10, -29_999_995],
            -64,
            320,
            &[(-1_875_000, -1_875_000)],
        );
        assert_eq!(
            rows,
            (-30_000_000..=-29_999_995)
                .map(|z| (z, vec![(-30_000_000, -29_999_995)]))
                .collect::<Vec<_>>()
        );
        let (_, _, rows) = debug_structure_fill_rows(
            [29_999_990, 0, 0],
            [30_000_005, 10, 10],
            -64,
            320,
            &[(1_874_999, 0)],
        );
        assert_eq!(
            rows,
            (0..=10)
                .map(|z| (z, vec![(29_999_990, 29_999_999)]))
                .collect::<Vec<_>>()
        );
    }
}
