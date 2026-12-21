//! Paintings: `HangingEntityItem.useOn` placement with `Painting.create`'s
//! variant choice (or the stack's `painting/variant`), `HangingEntity.survives`
//! checks every 100 ticks, breaking by attack (`dropItem`), saving, and
//! `PaintingRenderer` quads.
use super::{Game, Hit, entity_culling::default_range};
use horizon_client::{
    entities::{ItemFrame, Painting},
    items::ItemStack,
    mesher::Vertex,
};
use horizon_core::geometry::{Aabb, Vec3};
use std::sync::Arc;

/// A `painting_variant` and whether `#placeable` lists it (in tag order).
#[derive(Clone, Debug)]
pub(super) struct Variant {
    pub id: Arc<str>,
    pub asset: String,
    pub width: i32,
    pub height: i32,
    /// `PaintingVariant.title` and `author`: text components.
    pub title: Option<serde_json::Value>,
    pub author: Option<serde_json::Value>,
}
/// Variants by id plus the `#minecraft:placeable` list.
#[derive(Clone, Default)]
pub(super) struct PaintingVariants {
    pub all: Vec<Variant>,
    pub placeable: Vec<Arc<str>>,
}

fn json_int(value: Option<&serde_json::Value>) -> Option<i64> {
    let value = value?;
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|u| i64::try_from(u).ok()))
        .or_else(|| match value.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9.0e18 => Some(f as i64),
            _ => None,
        })
}

fn parse_variant(id: &str, v: &serde_json::Value) -> Option<Variant> {
    let default_asset = id.split_once(':').map_or(id, |(_, path)| path);
    // Match `lan::data::validate_painting_variant`: require integer (or
    // whole-valued float) width/height and range-check the i64 before
    // narrowing so out-of-range pack sizes (e.g. 4294967297) cannot wrap.
    let (Some(raw_width), Some(raw_height)) = (json_int(v.get("width")), json_int(v.get("height")))
    else {
        log::warn!("Horizon: painting_variant {id} is missing integer width/height, skipped");
        return None;
    };
    if !(1..=16).contains(&raw_width) || !(1..=16).contains(&raw_height) {
        log::warn!(
            "Horizon: painting_variant {id} has out-of-range size {raw_width}x{raw_height}, skipped"
        );
        return None;
    }
    let (width, height) = (raw_width as i32, raw_height as i32);
    Some(Variant {
        id: Arc::from(id),
        asset: v["asset_id"]
            .as_str()
            .unwrap_or(default_asset)
            .trim_start_matches("minecraft:")
            .to_owned(),
        width,
        height,
        title: v.get("title").cloned(),
        author: v.get("author").cloned(),
    })
}

/// The atlas sprite key for a variant's `asset_id`: the texture lives at
/// `assets/<ns>/textures/painting/<path>.png`, packed as `painting/<path>`
/// for the `minecraft` namespace and `<ns>:painting/<path>` for any other
/// (the name the atlas walk gives a non-minecraft texture).
fn sprite_key(asset: &str) -> String {
    match asset.split_once(':') {
        Some((ns, path)) if ns != "minecraft" => format!("{ns}:painting/{path}"),
        _ => format!(
            "painting/{}",
            asset.strip_prefix("minecraft:").unwrap_or(asset)
        ),
    }
}

impl PaintingVariants {
    /// The table a connected client plays with: the server's synced
    /// `painting_variant` registry, in network order. A pack-added or
    /// pack-replaced entry carries its data (see `lan::data`); an entry
    /// without data keeps the prepared table's variant of that name, and
    /// `#minecraft:placeable` comes from the server's synced tag when sent.
    /// `None` when the server sent no painting registry at all.
    pub fn from_synced(
        registries: &horizon_protocol::registry::Dynamic,
        fallback: &Self,
    ) -> Option<Self> {
        let entries = registries.registries.get("minecraft:painting_variant")?;
        if entries.is_empty() {
            return None;
        }
        let all: Vec<Variant> = entries
            .iter()
            .filter_map(|(name, data)| match data {
                Some(tag) => {
                    let json = horizon_client::scoreboard::tag_to_json(tag);
                    parse_variant(name, &json)
                }
                None => fallback.get(name).cloned(),
            })
            .collect();
        let known: std::collections::HashSet<&str> = all.iter().map(|v| &*v.id).collect();
        let placeable = match registries
            .tags
            .get("minecraft:painting_variant")
            .and_then(|tags| tags.get("minecraft:placeable"))
        {
            Some(ids) => ids
                .iter()
                .filter_map(|id| entries.get(*id as usize))
                .map(|(name, _)| name.clone())
                .filter(|name| known.contains(name.as_str()))
                .map(Arc::from)
                .collect(),
            None => fallback
                .placeable
                .iter()
                .filter(|id| {
                    let id: &str = id;
                    known.contains(&id)
                })
                .cloned()
                .collect(),
        };
        Some(Self { all, placeable })
    }

    pub fn load(root: &std::path::Path) -> Self {
        Self::load_with_overlay(root, &horizon_world::loot::PackOverlay::NONE)
    }

    pub fn load_with_overlay(
        root: &std::path::Path,
        overlay: &horizon_world::loot::PackOverlay<'_>,
    ) -> Self {
        use horizon_world::{loot::PackOverlay, tag_layers::TagLayers};
        use std::collections::{BTreeMap, HashMap, HashSet};

        let namespaces = horizon_world::json_folder::namespaces(&root.join("data"));
        let mut raw_variants: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        for ns in &namespaces {
            let dir = root.join(format!("data/{ns}/painting_variant"));
            let Ok(folder) = horizon_world::json_folder::read(&dir) else {
                continue;
            };
            for file in &folder.files {
                let id = format!("{ns}:{}", file.name);
                if overlay.hides_id("painting_variant", &id) {
                    continue;
                }
                let Ok(v) =
                    serde_json::from_slice::<serde_json::Value>(file.bytes().unwrap_or_default())
                else {
                    continue;
                };
                raw_variants.insert(id, v);
            }
        }
        for (id, versions) in overlay.kind("painting_variant") {
            match serde_json::from_slice::<serde_json::Value>(PackOverlay::top(versions)) {
                Ok(v) => {
                    raw_variants.insert(id.to_owned(), v);
                }
                Err(e) => {
                    log::warn!("Horizon: data pack painting_variant {id} skipped: {e}");
                }
            }
        }
        raw_variants.retain(|id, v| overlay.conditions.allows_id(v, "painting_variant", id));

        let mut all: Vec<Variant> = raw_variants
            .iter()
            .filter_map(|(id, v)| parse_variant(id, v))
            .collect();
        // Match vanilla `ResourceManagerRegistryLoadTask` / `lan::data::file_order`:
        // path (`<path>.json`) first, then namespace, so `saved_or_default` picks the
        // same first variant on both server and synced client.
        all.sort_by_cached_key(|v| {
            let (ns, path) = v.id.split_once(':').unwrap_or(("minecraft", &*v.id));
            (format!("{path}.json"), ns.to_owned())
        });
        let known: HashSet<&str> = all.iter().map(|v| &*v.id).collect();

        let mut raw_tags: HashMap<String, TagLayers> = HashMap::new();
        for ns in &namespaces {
            let dir = root.join(format!("data/{ns}/tags/painting_variant"));
            let Ok(folder) = horizon_world::json_folder::read(&dir) else {
                continue;
            };
            for file in &folder.files {
                if overlay.hides(ns, &format!("tags/painting_variant/{}.json", file.name)) {
                    continue;
                }
                let tag = format!("{ns}:{}", file.name);
                let Ok(v) =
                    serde_json::from_slice::<serde_json::Value>(file.bytes().unwrap_or_default())
                else {
                    continue;
                };
                raw_tags.insert(tag, TagLayers::from_file(&v));
            }
        }
        for (id, versions) in overlay.tag_kind("painting_variant") {
            for bytes in versions {
                match serde_json::from_slice::<serde_json::Value>(bytes) {
                    Ok(v) => {
                        if overlay
                            .conditions
                            .allows_id(&v, "tags/painting_variant", &id)
                        {
                            raw_tags.entry(id.clone()).or_default().push(&v);
                        }
                    }
                    Err(e) => {
                        log::warn!("Horizon: tag {id} from a data pack skipped: {e}");
                    }
                }
            }
        }
        let mut resolved = TagLayers::resolve_all(raw_tags, |id| known.contains(id));
        let placeable = resolved
            .remove("minecraft:placeable")
            .unwrap_or_default()
            .into_iter()
            .map(Arc::from)
            .collect();

        Self { all, placeable }
    }
    pub fn get(&self, id: &str) -> Option<&Variant> {
        self.all.iter().find(|v| &*v.id == id)
    }
    /// The variant a stack's `painting/variant` component names.
    pub fn of_stack(&self, stack: &ItemStack) -> Option<&Variant> {
        let id = horizon_client::save::text(stack.data()?.other("minecraft:painting/variant"))?;
        self.get(&horizon_world::datafix::dynamic::namespaced(&id))
    }
    /// The largest `#minecraft:placeable` variants that satisfy `fits` (`Painting.create`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn placeable_candidates(&self, mut fits: impl FnMut(&Variant) -> bool) -> Vec<Variant> {
        let mut fitting: Vec<Variant> = self
            .placeable
            .iter()
            .filter_map(|id| self.get(id))
            .filter(|v| fits(v))
            .cloned()
            .collect();
        if let Some(largest) = fitting.iter().map(|v| v.width * v.height).max() {
            fitting.retain(|v| v.width * v.height >= largest);
        }
        fitting
    }
    /// `VariantUtils.readVariant` then `Painting.defineSynchedData`'s
    /// `VariantUtils.getAny`: a saved id that does not resolve, or none at all,
    /// leaves the registry's first variant in place. `Identifier.CODEC` reads a
    /// bare id in the `minecraft` namespace.
    pub fn saved_or_default(&self, id: Option<&str>) -> Option<Variant> {
        id.map(horizon_world::datafix::dynamic::namespaced)
            .and_then(|id| self.get(&id))
            .or_else(|| self.all.first())
            .cloned()
    }
}
fn overlaps(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|i| a.0[i] < b.1[i] && b.0[i] < a.1[i])
}
/// `HangingEntity.canCoexist(true)` for an item frame.
pub(super) fn frame_coexists(f: &ItemFrame, frames: &[ItemFrame], paintings: &[Painting]) -> bool {
    !frames
        .iter()
        .any(|o| o.id != f.id && o.facing == f.facing && overlaps(o.bounds(), f.bounds()))
        && !paintings
            .iter()
            .any(|o| o.step() == f.step() && overlaps(o.bounds(), f.bounds()))
}
/// `HangingEntity.canCoexist(false)` for a painting.
fn painting_coexists(p: &Painting, paintings: &[Painting], frames: &[ItemFrame]) -> bool {
    !paintings
        .iter()
        .any(|o| o.id != p.id && overlaps(o.bounds(), p.bounds()))
        && !frames
            .iter()
            .any(|o| o.step() == p.step() && overlaps(o.bounds(), p.bounds()))
}

/// `HangingEntityItem.mayPlace` for a painting: not a floor or ceiling.
/// Direction.get2DDataValue: south 0, west 1, north 2, east 3.
fn painting_facing(face: [i32; 3]) -> Option<u8> {
    if face[1] != 0 {
        return None;
    }
    Some(match face {
        [0, 0, 1] => 0,
        [-1, 0, 0] => 1,
        [0, 0, -1] => 2,
        _ => 3,
    })
}
/// Whether the camera, at the origin of `corners`' space, is on the side of the quad
/// that `normal` points to.
fn faces_camera(corners: &[glam::DVec3; 4], normal: glam::DVec3) -> bool {
    let centre = (corners[0] + corners[1] + corners[2] + corners[3]) / 4.0;
    normal.dot(-centre) > 0.0
}

impl Game<'_> {
    /// `HangingEntity.survives`: no block collision in the box, solid blocks
    /// (or diodes) behind it and no conflicting hanging entity overlapping it.
    pub(super) fn painting_survives(&self, p: &Painting) -> bool {
        let (lo, hi) = p.bounds();
        let bounds = Aabb::new(
            Vec3::new(lo[0], lo[1], lo[2]),
            Vec3::new(hi[0], hi[1], hi[2]),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        if !scene.unobstructed(bounds).unwrap_or(false) {
            return false;
        }
        horizon_gameplay::paintings::wall_support((lo, hi), p.step(), |x, y, z| {
            let f = self.res.facts().get(self.world.block(x, y, z));
            f.legacy_solid || f.has_class("DiodeBlock")
        }) && painting_coexists(p, &self.paintings, &self.item_frames)
    }
    /// `HangingEntityItem.useOn` on a client level: SUCCESS once
    /// `Painting.create` finds a surviving variant (and the stack's
    /// `painting/variant`, if any, also survives). The random pick and
    /// spawn are the server's.
    pub(super) fn painting_fits(&self, hit: &Hit, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:painting" {
            return false;
        }
        let Some(facing) = painting_facing(hit.face) else {
            return false;
        };
        let pos = [
            hit.pos[0] + hit.face[0],
            hit.pos[1],
            hit.pos[2] + hit.face[2],
        ];
        let mut candidate =
            horizon_gameplay::paintings::candidate(self.next_entity.wrapping_add(1), pos, facing);
        let mut any = false;
        for id in &self.painting_variants().placeable {
            let Some(v) = self.painting_variants().get(id) else {
                continue;
            };
            (candidate.width, candidate.height) = (v.width, v.height);
            if self.painting_survives(&candidate) {
                any = true;
                break;
            }
        }
        if !any {
            return false;
        }
        if let Some(v) = self.painting_variants().of_stack(stack).cloned() {
            (candidate.variant, candidate.width, candidate.height) = (v.id, v.width, v.height);
            return self.painting_survives(&candidate);
        }
        true
    }
    /// `HangingEntityItem.useOn` for a painting against `hit`'s face.
    pub(super) fn place_painting(&mut self, hit: &Hit, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:painting" {
            return false;
        }
        // HangingEntityItem.mayPlace: never on a top or bottom face (FAIL).
        let Some(facing) = painting_facing(hit.face) else {
            self.use_failed = true;
            return true;
        };
        let pos = [
            hit.pos[0] + hit.face[0],
            hit.pos[1],
            hit.pos[2] + hit.face[2],
        ];
        self.next_entity += 1;
        let mut candidate = horizon_gameplay::paintings::candidate(self.next_entity, pos, facing);
        // Painting.create: the largest placeable variants that survive, one at random.
        let variants = self.painting_variants().placeable.iter().filter_map(|id| {
            let v = self.painting_variants().get(id)?;
            Some((&v.id, v.width, v.height))
        });
        if !horizon_gameplay::paintings::select_variant(&mut candidate, variants, |p| {
            self.painting_survives(p)
        }) {
            // Nothing fits: CONSUME, which ItemStack.useOn still counts as a use.
            self.award_stat("used", &stack.item, 1);
            return true;
        }
        // EntityType.createDefaultStackConfig -> Painting.applyImplicitComponents:
        // the stack's `painting/variant` replaces the random pick, and that
        // painting has to survive where it goes (else the use is CONSUME).
        if let Some(v) = self.painting_variants().of_stack(stack).cloned() {
            (candidate.variant, candidate.width, candidate.height) = (v.id, v.width, v.height);
            if !self.painting_survives(&candidate) {
                self.award_stat("used", &stack.item, 1);
                return true;
            }
        }
        // `updateCustomEntityTag`: the item's `custom_data` and its `entity_data`
        // merged over the painting, so a `variant` there replaces the pick (and
        // has to survive, else the use is CONSUME).
        let own = horizon_client::entity_nbt::painting_to_nbt(&candidate, [0; 4], None);
        let mut raw = horizon_client::block_entity_item::stack_configured_entity_by(
            stack,
            world_items!(self).get(&stack.item),
            "minecraft:painting",
            &own,
            false,
        );
        if let Some((_, _, Some(variant))) = horizon_client::entity_nbt::painting_from_nbt(&raw)
            && *candidate.variant != *variant
            && let Some(v) = self
                .painting_variants()
                .get(&horizon_world::datafix::dynamic::namespaced(&variant))
                .cloned()
        {
            (candidate.variant, candidate.width, candidate.height) = (v.id, v.width, v.height);
            if !self.painting_survives(&candidate) {
                self.award_stat("used", &stack.item, 1);
                return true;
            }
        }
        if let horizon_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        if self.hanging_place_cancelled("minecraft:painting", pos) {
            return true;
        }
        // The item's `entity_data` is a compound `Entity.load` reads, `Tags` included.
        Self::normalize_loaded_tags(&mut raw);
        self.persist.raw.insert(candidate.id, raw);
        let (lo, hi) = candidate.bounds();
        let at = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        self.audio
            .play("minecraft:entity.painting.place", Some(at), 1.0, 1.0);
        // HangingEntityItem.useOn: ENTITY_PLACE at the painting, by the player, before it is
        // added; ItemStack.useOn then counts the use.
        let ctx = self.player_context(None);
        self.post_game_event("minecraft:entity_place", at, ctx);
        self.paintings.push(candidate);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        if !self.creative {
            self.consume_held_for_transfer();
        }
        self.award_stat("used", &stack.item, 1);
        // HangingEntityItem.useOn returns SUCCESS: the hand swings.
        self.swing_arm();
        true
    }
    /// The painting under the crosshair within reach and its distance.
    pub(super) fn painting_hit(&self) -> Option<(usize, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64)> = None;
        for (i, p) in self.paintings.iter().enumerate() {
            if self.same_camera_vehicle_chain(p.id) {
                continue;
            }
            let mut canceled = false;
            self.native_client_targeting("painting", p.id as i32, &mut canceled);
            if canceled {
                continue;
            }
            let (lo, hi) = p.bounds();
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for a in 0..3 {
                if dir[a].abs() < 1e-9 {
                    hit &= eye[a] >= lo[a] && eye[a] <= hi[a];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((i, t0));
            }
        }
        best
    }
    /// `BlockAttachedEntity.hurtServer` -> `kill` and `dropItem`. False when a mod kept it
    /// (`native_hanging_break`): it stays at `index`.
    pub(super) fn break_painting(&mut self, index: usize, by_player: bool) -> bool {
        self.break_painting_by(
            index,
            by_player,
            by_player.then_some(super::commands::Target::Player),
        )
    }
    /// `BlockAttachedEntity.kill`: `ENTITY_DIE` at the painting, then `dropItem`.
    pub(super) fn break_painting_by(
        &mut self,
        index: usize,
        by_player: bool,
        source: Option<super::commands::Target>,
    ) -> bool {
        let Some((p, at)) = self.remove_painting(index, by_player) else {
            return false;
        };
        // BlockAttachedEntity.kill, before dropItem.
        self.entity_killed_event_by(at, source);
        self.drop_painting_from(p, at, source);
        true
    }
    /// `BlockAttachedEntity.tick`: a painting whose `survives()` failed is
    /// `discard()`ed and drops its item, with no game event.
    pub(super) fn discard_painting(&mut self, index: usize) -> bool {
        let Some((p, at)) = self.remove_painting(index, false) else {
            return false;
        };
        self.drop_painting(p, at, false);
        true
    }
    /// The removal `kill` and `discard` share: the mod hook, the entity, its
    /// chunk's save mark and the centre of its box.
    fn remove_painting(&mut self, index: usize, by_player: bool) -> Option<(Painting, [f64; 3])> {
        let (id, pos) = (self.paintings[index].id, self.paintings[index].pos);
        if self.hanging_break_cancelled("minecraft:painting", pos, by_player) {
            return None;
        }
        // The hook had `&mut self`: find the painting again by id.
        let index = self.paintings.iter().position(|p| p.id == id)?;
        let p = self.paintings.remove(index);
        let (lo, hi) = p.bounds();
        let at = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        self.world.mark_dirty((p.pos[0] >> 4, p.pos[2] >> 4));
        Some((p, at))
    }
    /// `Painting.dropItem`: the break sound, then the item unless drops are off
    /// or the player who broke it has infinite materials. The item carries the
    /// painting's `getCustomName` as `DataComponents.CUSTOM_NAME`.
    fn drop_painting(&mut self, p: Painting, at: [f64; 3], by_player: bool) {
        let source = by_player.then_some(super::commands::Target::Player);
        self.drop_painting_from(p, at, source);
    }
    /// `drop_painting` with the damage source's entity: a blast's cause can be
    /// the player whose infinite materials suppress the drop.
    fn drop_painting_from(
        &mut self,
        p: Painting,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
        {
            return;
        }
        self.audio
            .play("minecraft:entity.painting.break", Some(at), 1.0, 1.0);
        // Painting.dropItem: a causing player with infinite materials drops
        // nothing, and neither does a blast they set off.
        if self.causing_abilities(source).0 {
            return;
        }
        let mut stack = ItemStack::new("minecraft:painting", 1);
        // `getCustomName`: the painting's saved `CustomName` (the placing
        // stack's name, or one `/data` gave it), still kept by its id.
        if let Some(name) = self
            .persist
            .raw
            .get(&p.id)
            .and_then(|raw| raw.get("CustomName"))
        {
            stack.data_mut().custom_name = Some(name.clone());
        }
        self.spawn_item(
            stack,
            super::frames::hanging_drop_position(at, p.step()),
            [0.0; 3],
            10,
        );
    }
    /// BlockAttachedEntity.tick: check survival every 100 ticks.
    pub(super) fn tick_paintings(&mut self) {
        self.native_painting_sizes();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        let ids: Vec<u32> = self.paintings.iter().map(|p| p.id).collect();
        let mut hint = 0;
        for id in ids {
            let Some(i) = (if self.paintings.get(hint).is_some_and(|p| p.id == id) {
                Some(hint)
            } else {
                self.paintings.iter().position(|p| p.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            let (lo, hi) = self.paintings[i].bounds();
            let centre = [0, 2].map(|k| ((lo[k] + hi[k]) / 2.0).floor() as i32);
            if !ticking(centre[0], centre[1]) {
                continue;
            }
            if !self.native_tick_pre_one(&mut round, id, "minecraft:painting") {
                continue;
            }
            // The hook had `&mut self`: find the painting again by id.
            let Some(i) = (if self.paintings.get(i).is_some_and(|p| p.id == id) {
                Some(i)
            } else {
                self.paintings.iter().position(|p| p.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            // A Pre hook may have discarded this painting: removal is only
            // queued, so it is still listed. Skip its tick body and Post
            // and leave it for the sweep.
            if self
                .persist
                .removals
                .contains(&super::commands::Target::Painting(id))
            {
                continue;
            }
            // `Entity.checkBelowWorld`: discarded silently every tick, before
            // the 100-tick survival check below (no drop, no sound).
            if (lo[1] + hi[1]) / 2.0 < self.world.below_world_y() {
                let p = self.paintings.remove(i);
                self.world.modified.insert((p.pos[0] >> 4, p.pos[2] >> 4));
                continue;
            }
            self.paintings[i].check_interval += 1;
            if self.paintings[i].check_interval >= 100 {
                self.paintings[i].check_interval = 0;
                let p = self.paintings[i].clone();
                if !self.painting_survives(&p) && self.discard_painting(i) {
                    continue;
                }
            }
            if self.paintings.get(i).is_some_and(|p| p.id == id)
                || self.paintings.iter().any(|p| p.id == id)
            {
                self.native_tick_post_one(&round, id, "minecraft:painting");
            }
        }
    }

    /// PaintingRenderer: the variant on the front, the back texture behind and
    /// on the edges.
    pub(super) fn painting_geometry<'a>(
        &'a self,
        camera: glam::DVec3,
        key: &'a mut String,
    ) -> impl FnMut(&Painting, &mut Vec<Vertex>) + 'a {
        let sprites = &self.gui.atlas.sprites;
        let back = sprites.get("painting/back").copied();
        let scale = self.view_scale();
        move |p, out| {
            let Some(back) = back else { return };
            // EntityRenderer.shouldRender: the default range and its box,
            // measured from the box's centre (HangingEntity's position).
            let (lo, hi) = p.bounds();
            let (lo, hi) = (glam::DVec3::from(lo), glam::DVec3::from(hi));
            let range = default_range(hi - lo, scale);
            let Some(sight) = self.entity_sight(camera, (lo + hi) / 2.0, range, lo, hi) else {
                return;
            };
            let culling = self.sighted_decision(sight, || self.entity_cull_decision(p, 1.0));
            if culling.hides_entity() {
                return;
            }
            let Some(v) = self.painting_variants().get(&p.variant) else {
                return;
            };
            key.clear();
            key.push_str(&sprite_key(&v.asset));
            let Some(front) = sprites.get(key.as_str()).copied() else {
                return;
            };
            let (lo, hi) = p.bounds();
            let c = glam::DVec3::new(
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ) - camera;
            let s = p.step().map(f64::from);
            let l = p.left().map(f64::from);
            let out_dir = glam::DVec3::new(s[0], 0.0, s[2]);
            // The viewer's right is the painting's left.
            let right = glam::DVec3::new(l[0], 0.0, l[2]);
            let up = glam::DVec3::Y;
            let (hw, hh, d) = (
                f64::from(p.width) / 2.0,
                f64::from(p.height) / 2.0,
                1.0 / 32.0,
            );
            let entity_start = out.len();
            self.mark_motion(entity_start, Self::MOTION_OBJECT | u64::from(p.id));
            let light = self.world.light(p.pos[0], p.pos[1], p.pos[2]);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let mut quad =
                |corners: [glam::DVec3; 4], normal: glam::DVec3, uv: [[f32; 2]; 4], shade: f32| {
                    // Back faces are culled, as the entity pipeline culls them: inside the
                    // painting's box nothing of it shows. `corners` are relative to the camera.
                    if !faces_camera(&corners, normal) {
                        return;
                    }
                    let k = (255.0 * shade) as u32;
                    let color = 0xFF00_0000 | k << 16 | k << 8 | k;
                    for (p, uv) in corners.iter().zip(uv) {
                        out.push(Vertex {
                            normal: [0; 4],
                            pos: p.as_vec3().to_array(),
                            uv,
                            layer: 0,
                            color,
                            light: packed,

                            glint_uv: [0.0, 0.0],
                        });
                    }
                };
            let full = |r: horizon_client::hud::Rect| {
                [[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]]
            };
            let f = c + out_dir * d;
            quad(
                [
                    f - right * hw - up * hh,
                    f + right * hw - up * hh,
                    f + right * hw + up * hh,
                    f - right * hw + up * hh,
                ],
                out_dir,
                full(front),
                1.0,
            );
            let b = c - out_dir * d;
            let back_corners = [
                b + right * hw - up * hh,
                b - right * hw - up * hh,
                b - right * hw + up * hh,
                b + right * hw + up * hh,
            ];
            if faces_camera(&back_corners, -out_dir) {
                let world_b = c + camera - out_dir * (d + 0.5);
                let ext = right.abs() * hw + up.abs() * hh;
                let blo = world_b - ext + glam::DVec3::splat(1.0e-7);
                let bhi = world_b + ext - glam::DVec3::splat(1.0e-7);
                let mut backing_opaque = true;
                'backing: for x in blo.x.floor() as i32..=bhi.x.floor() as i32 {
                    for y in blo.y.floor() as i32..=bhi.y.floor() as i32 {
                        for z in blo.z.floor() as i32..=bhi.z.floor() as i32 {
                            if !horizon_client_gameplay::occlusion_culling::opaque(
                                self.res.facts().get(self.world.block(x, y, z)),
                            ) {
                                backing_opaque = false;
                                break 'backing;
                            }
                        }
                    }
                }
                if !backing_opaque {
                    quad(back_corners, -out_dir, full(back), 0.8);
                }
            }
            // Edges: a one-pixel strip of the back texture.
            let strip = [
                [back.u0, back.v0 + (back.v1 - back.v0) / 16.0],
                [back.u1, back.v0 + (back.v1 - back.v0) / 16.0],
                [back.u1, back.v0],
                [back.u0, back.v0],
            ];
            let (t, bt) = (up * hh, -up * hh);
            quad(
                [
                    b + t + right * hw,
                    b + t - right * hw,
                    f + t - right * hw,
                    f + t + right * hw,
                ],
                up,
                strip,
                1.0,
            );
            quad(
                [
                    f + bt + right * hw,
                    f + bt - right * hw,
                    b + bt - right * hw,
                    b + bt + right * hw,
                ],
                -up,
                strip,
                0.5,
            );
            quad(
                [
                    b - right * hw - up * hh,
                    f - right * hw - up * hh,
                    f - right * hw + up * hh,
                    b - right * hw + up * hh,
                ],
                -right,
                strip,
                0.6,
            );
            quad(
                [
                    f + right * hw - up * hh,
                    b + right * hw - up * hh,
                    b + right * hw + up * hh,
                    f + right * hw + up * hh,
                ],
                right,
                strip,
                0.6,
            );
            self.finish_lit_entity(culling, p, out, entity_start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanging_entities_block_overlapping_other_types() {
        let p = Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 1,
            pos: [0, 0, 0],
            facing: 0,
            variant: Arc::from("minecraft:kebab"),
            width: 1,
            height: 1,
            check_interval: 0,
            size_answer: None,
        };
        let mut f = ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 2,
            pos: [0, 0, 0],
            facing: 3,
            glow: false,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            custom_name: None,
            random: horizon_core::random::EntityRandom::own(horizon_client::random_source::entity()),
            size_answer: None,
        };
        for glow in [false, true] {
            f.glow = glow;
            assert!(!frame_coexists(&f, &[], std::slice::from_ref(&p)));
            assert!(!painting_coexists(&p, &[], std::slice::from_ref(&f)));
            f.pos = [2, 0, 0];
            assert!(frame_coexists(&f, &[], std::slice::from_ref(&p)));
            assert!(painting_coexists(&p, &[], std::slice::from_ref(&f)));
            f.pos = [0, 0, 0];
        }
    }

    /// `HangingEntityItem.useOn` returns SUCCESS (the hand swings) when a
    /// painting is created on a wall. Floor, ceiling, or a failed create is
    /// CONSUME: no swing.
    fn painting_use_on_swings(face: [i32; 3], created: bool) -> bool {
        painting_facing(face).is_some() && created
    }

    #[test]
    fn placing_a_painting_on_a_wall_swings() {
        assert!(painting_use_on_swings([0, 0, 1], true));
        assert!(painting_use_on_swings([-1, 0, 0], true));
        assert!(painting_use_on_swings([0, 0, -1], true));
        assert!(painting_use_on_swings([1, 0, 0], true));
        assert!(!painting_use_on_swings([0, 1, 0], true));
        assert!(!painting_use_on_swings([0, -1, 0], true));
        assert!(!painting_use_on_swings([0, 0, 1], false));
    }

    fn write_file(path: &std::path::Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn datapack_painting_variants_and_placeable_tag_replacement() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("prepared");
        write_file(
            &root.join("data/minecraft/painting_variant/kebab.json"),
            r#"{"asset_id":"minecraft:kebab","width":1,"height":1}"#,
        );
        write_file(
            &root.join("data/minecraft/tags/painting_variant/placeable.json"),
            r#"{"values":["minecraft:kebab"]}"#,
        );

        let packs_dir = scratch.path().join("datapacks");
        let pack_a = packs_dir.join("a_custom");
        write_file(
            &pack_a.join("pack.mcmeta"),
            r#"{"pack":{"description":"Custom painting"}}"#,
        );
        write_file(
            &pack_a.join("data/demo/painting_variant/mural.json"),
            r#"{"asset_id":"demo:mural","width":2,"height":1}"#,
        );
        write_file(
            &pack_a.join("data/demo/tags/painting_variant/custom.json"),
            r#"{"values":["demo:mural"]}"#,
        );
        write_file(
            &pack_a.join("data/minecraft/tags/painting_variant/placeable.json"),
            r##"{"replace":true,"values":["#demo:custom"]}"##,
        );

        let packs = horizon_client::datapack::discover_folder(&packs_dir);
        let refs: Vec<&_> = packs.iter().collect();
        let store = horizon_client::datapack::DataStore::load(&refs);
        let files: Vec<_> = store.files.into_iter().collect();
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let loaded = PaintingVariants::load_with_overlay(&root, &overlay);

        let mural = loaded
            .get("demo:mural")
            .expect("custom data-pack painting variant loaded");
        assert_eq!((mural.width, mural.height), (2, 1));
        assert_eq!(mural.asset, "demo:mural");
        assert!(loaded.get("minecraft:kebab").is_some());
        let placeable: Vec<&str> = loaded.placeable.iter().map(AsRef::as_ref).collect();
        assert_eq!(placeable, vec!["demo:mural"]);
        let picked = loaded.placeable_candidates(|_| true);
        assert_eq!(picked.len(), 1);
        assert_eq!(&*picked[0].id, "demo:mural");

        // Higher-priority pack overrides variant dimensions and appends to placeable.
        let pack_b = packs_dir.join("b_override");
        write_file(
            &pack_b.join("pack.mcmeta"),
            r#"{"pack":{"description":"Override painting"}}"#,
        );
        write_file(
            &pack_b.join("data/demo/painting_variant/mural.json"),
            r#"{"asset_id":"minecraft:kebab","width":3,"height":2}"#,
        );
        write_file(
            &pack_b.join("data/minecraft/tags/painting_variant/placeable.json"),
            r#"{"values":["minecraft:kebab"]}"#,
        );

        let mut packs = horizon_client::datapack::discover_folder(&packs_dir);
        packs.sort_by(|a, b| a.id.cmp(&b.id));
        let refs: Vec<&_> = packs.iter().collect();
        let store = horizon_client::datapack::DataStore::load(&refs);
        let files: Vec<_> = store.files.into_iter().collect();
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let layered = PaintingVariants::load_with_overlay(&root, &overlay);

        let mural = layered.get("demo:mural").expect("overridden mural present");
        assert_eq!((mural.width, mural.height), (3, 2));
        assert_eq!(mural.asset, "kebab");
        let placeable: Vec<&str> = layered.placeable.iter().map(AsRef::as_ref).collect();
        assert_eq!(placeable, vec!["demo:mural", "minecraft:kebab"]);

        // Reloading without the packs drops the custom variant and restores vanilla placeable.
        let vanilla =
            PaintingVariants::load_with_overlay(&root, &horizon_world::loot::PackOverlay::NONE);
        assert!(vanilla.get("demo:mural").is_none());
        let placeable: Vec<&str> = vanilla.placeable.iter().map(AsRef::as_ref).collect();
        assert_eq!(placeable, vec!["minecraft:kebab"]);
        let picked = vanilla.placeable_candidates(|_| true);
        assert_eq!(picked.len(), 1);
        assert_eq!(&*picked[0].id, "minecraft:kebab");
    }

    #[test]
    fn out_of_range_sizes_are_rejected_before_narrowing() {
        // 4294967297 cast to i32 first would wrap to 1 and slip through.
        let wrapped =
            serde_json::json!({"asset_id": "demo:mural", "width": 4294967297u64, "height": 1});
        assert!(parse_variant("demo:mural", &wrapped).is_none());
        let wrapped_height =
            serde_json::json!({"asset_id": "demo:mural", "width": 1, "height": 4294967312u64});
        assert!(parse_variant("demo:mural", &wrapped_height).is_none());
        for (width, height, ok) in [(1, 1, true), (16, 16, true), (17, 1, false), (0, 1, false)] {
            let v = serde_json::json!({"width": width, "height": height});
            assert_eq!(
                parse_variant("demo:mural", &v).is_some(),
                ok,
                "{width}x{height}"
            );
        }
        // Whole-valued floats (e.g. 2.0) are accepted like `lan::data`;
        // fractional floats and missing dimensions are rejected.
        let float_int = serde_json::json!({"asset_id": "demo:mural", "width": 2.0, "height": 1.0});
        let parsed = parse_variant("demo:mural", &float_int).expect("whole float dimensions valid");
        assert_eq!((parsed.width, parsed.height), (2, 1));
        assert!(
            parse_variant(
                "demo:mural",
                &serde_json::json!({"asset_id": "demo:mural", "width": 2.5, "height": 1})
            )
            .is_none()
        );
        assert!(
            parse_variant(
                "demo:mural",
                &serde_json::json!({"asset_id": "demo:mural", "width": 2})
            )
            .is_none()
        );
        assert!(
            parse_variant(
                "demo:mural",
                &serde_json::json!({"asset_id": "demo:mural", "height": 2})
            )
            .is_none()
        );
    }

    #[test]
    fn loaded_variants_follow_vanilla_file_order() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("prepared");
        write_file(
            &root.join("data/minecraft/painting_variant/alban.json"),
            r#"{"asset_id":"minecraft:alban","width":1,"height":1}"#,
        );
        write_file(
            &root.join("data/minecraft/painting_variant/x.json"),
            r#"{"asset_id":"minecraft:x","width":1,"height":1}"#,
        );
        write_file(
            &root.join("data/minecraft/painting_variant/x-y.json"),
            r#"{"asset_id":"minecraft:x-y","width":1,"height":1}"#,
        );
        let packs_dir = scratch.path().join("datapacks");
        let pack = packs_dir.join("aaa_pack");
        write_file(
            &pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"Ordering test"}}"#,
        );
        write_file(
            &pack.join("data/aaa/painting_variant/zzz.json"),
            r#"{"asset_id":"aaa:zzz","width":1,"height":1}"#,
        );
        let packs = horizon_client::datapack::discover_folder(&packs_dir);
        let refs: Vec<&_> = packs.iter().collect();
        let store = horizon_client::datapack::DataStore::load(&refs);
        let files: Vec<_> = store.files.into_iter().collect();
        let overlay = horizon_world::loot::PackOverlay::new(&files);
        let loaded = PaintingVariants::load_with_overlay(&root, &overlay);
        let ids: Vec<&str> = loaded.all.iter().map(|v| &*v.id).collect();
        assert_eq!(
            ids,
            vec![
                "minecraft:alban",
                "minecraft:x-y",
                "minecraft:x",
                "aaa:zzz",
            ]
        );
        let default_variant = loaded
            .saved_or_default(Some("missing:removed"))
            .expect("default variant");
        assert_eq!(&*default_variant.id, "minecraft:alban");
    }

    #[test]
    fn sprite_keys_place_the_namespace_before_the_painting_path() {
        assert_eq!(sprite_key("kebab"), "painting/kebab");
        assert_eq!(sprite_key("minecraft:kebab"), "painting/kebab");
        assert_eq!(sprite_key("demo:mural"), "demo:painting/mural");
    }

    #[test]
    fn a_connected_client_builds_its_table_from_the_synced_registry() {
        use horizon_core::nbt::{JavaString, Tag};
        let fallback = PaintingVariants {
            all: vec![Variant {
                id: Arc::from("minecraft:kebab"),
                asset: "kebab".to_owned(),
                width: 1,
                height: 1,
                title: None,
                author: None,
            }],
            placeable: vec![Arc::from("minecraft:kebab")],
        };
        // The server's registry: a pack's 2x1 kebab override and its new
        // demo:mural, both carried with data; placeable replaced by tag.
        let mural = Tag::compound([
            ("asset_id", Tag::String(JavaString::from("demo:mural"))),
            ("width", Tag::Int(2)),
            ("height", Tag::Int(1)),
        ]);
        let kebab_override = Tag::compound([
            ("asset_id", Tag::String(JavaString::from("minecraft:kebab"))),
            ("width", Tag::Int(2)),
            ("height", Tag::Int(1)),
        ]);
        let mut registries = horizon_protocol::registry::Dynamic::default();
        registries.registries.insert(
            "minecraft:painting_variant".to_owned(),
            vec![
                ("minecraft:kebab".to_owned(), Some(kebab_override)),
                ("demo:mural".to_owned(), Some(mural)),
            ],
        );
        registries.tags.insert(
            "minecraft:painting_variant".to_owned(),
            [("minecraft:placeable".to_owned(), vec![1, 0])]
                .into_iter()
                .collect(),
        );
        let table = PaintingVariants::from_synced(&registries, &fallback)
            .expect("the synced registry builds a table");
        let mural = table.get("demo:mural").expect("pack variant present");
        assert_eq!(
            (mural.width, mural.height, mural.asset.as_str()),
            (2, 1, "demo:mural")
        );
        let kebab = table.get("minecraft:kebab").expect("kebab present");
        assert_eq!((kebab.width, kebab.height), (2, 1));
        let placeable: Vec<&str> = table.placeable.iter().map(AsRef::as_ref).collect();
        assert_eq!(placeable, vec!["demo:mural", "minecraft:kebab"]);
        assert!(
            PaintingVariants::from_synced(
                &horizon_protocol::registry::Dynamic::default(),
                &fallback
            )
            .is_none()
        );

        // Consecutive connection to a vanilla server whose registry omits data
        // for `minecraft:kebab`: rebuilding against the untouched prepared
        // fallback restores vanilla 1x1 kebab and drops the prior server's pack
        // variant.
        let mut second = horizon_protocol::registry::Dynamic::default();
        second.registries.insert(
            "minecraft:painting_variant".to_owned(),
            vec![("minecraft:kebab".to_owned(), None)],
        );
        let second_table = PaintingVariants::from_synced(&second, &fallback)
            .expect("the second connection builds a table");
        let kebab = second_table
            .get("minecraft:kebab")
            .expect("vanilla kebab present");
        assert_eq!((kebab.width, kebab.height), (1, 1));
        assert!(second_table.get("demo:mural").is_none());
    }
}

#[cfg(test)]
#[path = "tests/painting_drop_tests.rs"]
mod painting_drop_tests;

#[cfg(test)]
mod face_tests {
    use super::faces_camera;
    use glam::DVec3;

    /// A quad at z = 2 facing -z (towards a camera at the origin) shows; seen from behind
    /// (the camera on the other side, the quad now at z = -2) it does not.
    #[test]
    fn a_quad_shows_only_to_the_side_it_faces() {
        let at = |z: f64| {
            [
                DVec3::new(-1.0, -1.0, z),
                DVec3::new(1.0, -1.0, z),
                DVec3::new(1.0, 1.0, z),
                DVec3::new(-1.0, 1.0, z),
            ]
        };
        let normal = DVec3::new(0.0, 0.0, -1.0);
        assert!(faces_camera(&at(2.0), normal));
        assert!(!faces_camera(&at(-2.0), normal));
        // Edge on: nothing to draw.
        assert!(!faces_camera(&at(0.0), normal));
    }
}
