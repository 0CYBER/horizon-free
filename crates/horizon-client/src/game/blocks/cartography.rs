//! The cartography table (`CartographyTableMenu` on the menu engine,
//! `CartographyTableScreen`): zooming a map out with paper, cloning it with
//! an empty map, locking it with a glass pane. The engine reads the level's
//! maps through `LevelMaps`; the scaled and locked copies a take makes
//! (`MapItem.scaleMap`, `lockMap`) are registered after the click. The
//! screen draws the preview with its error and lock sprites.
use super::{
    Game,
    maps::{MapData, map_id, shown_on_frame},
};
use horizon_client::{hud::HudBatch, items::ItemStack, menu::Maps};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

/// The level's maps as a menu sees them (`ContainerLevelAccess`): the
/// states of the maps the click can reach, and the copies it makes.
#[derive(Clone)]
pub(super) struct LevelMaps {
    states: RefCell<HashMap<i32, (bool, u8)>>,
    next_id: Cell<i32>,
    /// Shared atomic counter across concurrent regions: when present, `derive()` reserves
    /// globally unique map ids atomically so concurrent regions can never alias or panic.
    pool: Option<std::sync::Arc<std::sync::atomic::AtomicI32>>,
    /// (new id, source id, scaled) for each copy made.
    made: RefCell<Vec<(i32, i32, bool)>>,
}

impl Maps for LevelMaps {
    fn with_staged(&self, edit: &mut dyn FnMut(&dyn Maps) -> bool) -> bool {
        let staged = self.clone();
        if !edit(&staged) {
            return false;
        }
        self.states.replace(staged.states.into_inner());
        self.next_id.set(staged.next_id.get());
        self.made.replace(staged.made.into_inner());
        true
    }
    fn state(&self, id: i32) -> Option<(bool, u8)> {
        self.states.borrow().get(&id).copied()
    }

    fn derive(&self, id: i32, scale: bool) -> Option<i32> {
        let (_, s) = self.state(id)?;
        let new = match &self.pool {
            Some(pool) => pool.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1,
            None => {
                let new = self.next_id.get();
                self.next_id.set(new + 1);
                new
            }
        };
        let made = if scale {
            (false, (s + 1).min(4))
        } else {
            (true, s)
        };
        self.states.borrow_mut().insert(new, made);
        self.made.borrow_mut().push((new, id, scale));
        Some(new)
    }
}

impl Game<'_> {
    /// The maps of `stacks` (loaded as needed) for a menu over this level.
    pub(super) fn level_maps<'s>(
        &mut self,
        stacks: impl IntoIterator<Item = &'s ItemStack>,
    ) -> LevelMaps {
        let ids: Vec<i32> = stacks.into_iter().filter_map(map_id).collect();
        let mut states = HashMap::new();
        for id in ids {
            if let Some(m) = self.map(id) {
                states.insert(id, (m.locked, m.scale));
            }
        }
        let next_id = self.peek_map_id();
        let pool = self.map_id_pool();
        LevelMaps {
            states: RefCell::new(states),
            next_id: Cell::new(next_id),
            pool,
            made: RefCell::new(Vec::new()),
        }
    }

    /// The scaled and locked copies a menu made (`level.setMapData`).
    pub(super) fn register_made_maps(&mut self, maps: LevelMaps) {
        let reserved = maps.pool.is_some();
        for (id, source, scale) in maps.made.into_inner() {
            let Some(data) = self
                .map(source)
                .map(|m| if scale { m.scaled() } else { m.locked_copy() })
            else {
                continue;
            };
            if reserved {
                self.register_reserved_map(id, data);
            } else {
                let new = self.new_map_id(data);
                debug_assert_eq!(new, id, "map ids follow peek_map_id");
            }
        }
    }
    /// `CartographyTableScreen.extractBackground` after the background.
    pub(super) fn draw_cartography(&mut self, batch: &mut HudBatch, ox: f32, oy: f32) {
        let Some((map, extra)) = self
            .station
            .as_ref()
            .map(|s| (s.inputs[0].clone(), s.inputs[1].clone()))
        else {
            return;
        };
        let extra = extra.map(|e| e.item.to_string()).unwrap_or_default();
        let (duplicate, scaling, locking) = (
            extra == "minecraft:map",
            extra == "minecraft:paper",
            extra == "minecraft:glass_pane",
        );
        let id = map.as_ref().and_then(map_id);
        let state = id.and_then(|id| self.map(id).map(|m| (m.locked, m.scale)));
        // CartographyTableScreen: a map that is not in EXTENDABLE_MAPS gets
        // the error sprite instead of the scaled preview (the menu already
        // required the tag for the result).
        let extendable = map.as_ref().is_some_and(|m| {
            self.items()
                .item_tags
                .get("minecraft:extendable_maps")
                .is_some_and(|t| t.contains(&*m.item))
        });
        let mut locked = false;
        let error = "gui/sprites/container/cartography_table/error";
        if let Some((is_locked, scale)) = state {
            if is_locked {
                locked = true;
                if scaling || locking {
                    batch.sprite(&self.gui.atlas, error, ox + 35.0, oy + 31.0);
                }
            }
            if scaling && (!extendable || scale >= 4) {
                locked = true;
                batch.sprite(&self.gui.atlas, error, ox + 35.0, oy + 31.0);
            }
        }
        let sprite = |batch: &mut HudBatch, game: &Self, name: &str, x: f32, y: f32| {
            batch.sprite(
                &game.gui.atlas,
                &format!("gui/sprites/container/cartography_table/{name}"),
                ox + x,
                oy + y,
            );
        };
        let preview = |batch: &mut HudBatch, game: &mut Self, x: f32, y: f32, scale: f32| {
            if let Some((id, rect)) = id
                .filter(|_| state.is_some())
                .and_then(|id| game.map_texture(id).map(|rect| (id, rect)))
            {
                let size = 128.0 * scale;
                batch.rect_uv(ox + x, oy + y, size, size, rect, u32::MAX);
                game.draw_map_decorations(batch, id, ox + x, oy + y, scale);
            }
        };
        if scaling && !locked {
            sprite(batch, self, "scaled_map", 67.0, 13.0);
            preview(batch, self, 85.0, 31.0, 0.226);
        } else if duplicate {
            sprite(batch, self, "duplicated_map", 83.0, 13.0);
            preview(batch, self, 86.0, 16.0, 0.34);
            sprite(batch, self, "duplicated_map", 67.0, 29.0);
            preview(batch, self, 70.0, 32.0, 0.34);
        } else if locking {
            sprite(batch, self, "map", 67.0, 13.0);
            preview(batch, self, 71.0, 17.0, 0.45);
            sprite(batch, self, "locked", 118.0, 60.0);
        } else {
            sprite(batch, self, "map", 67.0, 13.0);
            preview(batch, self, 71.0, 17.0, 0.45);
        }
    }
}
impl Game<'_> {
    /// `GuiGraphicsExtractor.map`: map `id`'s decorations over its image at
    /// `(x, y)` drawn `scale` GUI pixels per map pixel. Only those with
    /// `renderOnFrame` (`MapDecorationType.showOnItemFrame`) are drawn: the
    /// screen's `map` skips the player arrows and the two markers.
    fn draw_map_decorations(&self, batch: &mut HudBatch, id: i32, x: f32, y: f32, scale: f32) {
        let Some(map) = self.maps.data.get(id) else {
            return;
        };
        for d in map.decorations.iter().filter(|d| shown_on_frame(d.sprite)) {
            let Some(s) = self.gui.atlas.gui_lookup(d.sprite) else {
                continue;
            };
            batch.quad(
                decoration_corners(d, x, y, scale),
                [[s.u0, s.v0], [s.u1, s.v0], [s.u1, s.v1], [s.u0, s.v1]],
                u32::MAX,
            );
            if let Some(name) = &d.name {
                let text = horizon_client::component::name_text(name);
                let f = self.gui.atlas.font.width_text(&text);
                if f > 0.0 {
                    let f1 = (25.0 / f).clamp(0.0, 6.0 / 9.0);
                    let mut temp = HudBatch::scratch([1, 1]);
                    temp.name_tag(&self.gui.atlas, &text, 0.0, 0xFFFF_FFFF, 0x8000_0000);
                    batch.patches.extend(temp.patches);
                    let tm = glam::Mat4::from_translation(glam::Vec3::new(
                        x + (f32::from(d.x) / 2.0 + 64.0) * scale,
                        y + (f32::from(d.y) / 2.0 + 64.0 + 4.0) * scale,
                        0.0,
                    )) * glam::Mat4::from_scale(glam::Vec3::splat(scale * f1));
                    for quad in temp.vertices.as_chunks::<6>().0 {
                        let corners = [quad[0], quad[1], quad[2], quad[5]].map(|v| {
                            let p = tm.transform_point3(glam::Vec3::new(v.pos[0], v.pos[1], 0.0));
                            [p.x, p.y]
                        });
                        let uvs = [quad[0].uv, quad[1].uv, quad[2].uv, quad[5].uv];
                        batch.quad(corners, uvs, quad[0].color);
                    }
                }
            }
        }
        // A native mod's own icons (`native_map_decorations`).
        for d in self.mod_map_decorations(id, true) {
            let Some(s) = self.gui.atlas.gui_lookup(&d.sprite) else {
                continue;
            };
            batch.quad(
                pose_corners(
                    super::maps::decoration_pose_at(d.x, d.y, d.rot, 0.0),
                    x,
                    y,
                    scale,
                ),
                [[s.u0, s.v0], [s.u1, s.v0], [s.u1, s.v1], [s.u0, s.v1]],
                u32::MAX,
            );
            if let Some(name) = &d.name
                && let Ok(text) = horizon_client::api_text::to_engine(name)
            {
                let f = self.gui.atlas.font.width_text(&text);
                if f > 0.0 {
                    let f1 = (25.0 / f).clamp(0.0, 6.0 / 9.0);
                    let mut temp = HudBatch::scratch([1, 1]);
                    temp.name_tag(&self.gui.atlas, &text, 0.0, 0xFFFF_FFFF, 0x8000_0000);
                    batch.patches.extend(temp.patches);
                    let tm = glam::Mat4::from_translation(glam::Vec3::new(
                        x + (f32::from(d.x) / 2.0 + 64.0) * scale,
                        y + (f32::from(d.y) / 2.0 + 64.0 + 4.0) * scale,
                        0.0,
                    )) * glam::Mat4::from_scale(glam::Vec3::splat(scale * f1));
                    for quad in temp.vertices.as_chunks::<6>().0 {
                        let corners = [quad[0], quad[1], quad[2], quad[5]].map(|v| {
                            let p = tm.transform_point3(glam::Vec3::new(v.pos[0], v.pos[1], 0.0));
                            [p.x, p.y]
                        });
                        let uvs = [quad[0].uv, quad[1].uv, quad[2].uv, quad[5].uv];
                        batch.quad(corners, uvs, quad[0].color);
                    }
                }
            }
        }
    }
}

/// Decoration `d`'s corners on screen, for a map drawn at `(x, y)` with
/// `scale` GUI pixels per map pixel: (-1, 1), (1, 1), (1, -1), (-1, -1)
/// under `MapRenderer.render`'s pose.
fn decoration_corners(d: &super::maps::Decoration, x: f32, y: f32, scale: f32) -> [[f32; 2]; 4] {
    pose_corners(super::maps::decoration_pose(d, 0.0), x, y, scale)
}
/// The corners of a decoration drawn under `pose` (`decoration_pose`), like
/// [`decoration_corners`].
fn pose_corners(pose: glam::Mat4, x: f32, y: f32, scale: f32) -> [[f32; 2]; 4] {
    let m = glam::Mat4::from_translation(glam::Vec3::new(x, y, 0.0))
        * glam::Mat4::from_scale(glam::Vec3::new(scale, scale, 1.0))
        * pose;
    [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].map(|(cx, cy)| {
        let p = m.transform_point3(glam::Vec3::new(cx, cy, 0.0));
        [p.x, p.y]
    })
}

impl MapData {
    /// `MapItemSavedData.scaled`: a fresh map one scale up around the same centre.
    pub(super) fn scaled(&self) -> MapData {
        let mut m = MapData::fresh(
            f64::from(self.center[0]),
            f64::from(self.center[1]),
            (self.scale + 1).min(4),
            &self.dimension,
        );
        m.tracking = self.tracking;
        m.unlimited = self.unlimited;
        m
    }
    /// `MapItemSavedData.locked`: the same pixels, banner markers and
    /// decorations, locked (the frame markers are not copied).
    pub(super) fn locked_copy(&self) -> MapData {
        let mut m = MapData::fresh(
            f64::from(self.center[0]),
            f64::from(self.center[1]),
            self.scale,
            &self.dimension,
        );
        m.center = self.center;
        m.colors = self.colors.clone();
        m.banners = self.banners.clone();
        m.decorations = self.decorations.clone();
        m.tracking = self.tracking;
        m.unlimited = self.unlimited;
        m.locked = true;
        m
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn staged_maps_restore_id_reservations_and_pending_copies_on_refusal() {
        for accepted in [false, true] {
            let maps = LevelMaps {
                states: RefCell::new(HashMap::from([(7, (false, 0))])),
                next_id: Cell::new(42),
                pool: None,
                made: RefCell::new(Vec::new()),
            };
            assert_eq!(
                maps.with_staged(&mut |staged| {
                    assert_eq!(staged.derive(7, true), Some(42));
                    assert_eq!(staged.state(42), Some((false, 1)));
                    accepted
                }),
                accepted
            );
            assert_eq!(maps.next_id.get(), if accepted { 43 } else { 42 });
            assert_eq!(maps.state(42), accepted.then_some((false, 1)));
            assert_eq!(
                maps.made.borrow().as_slice(),
                if accepted { &[(42, 7, true)][..] } else { &[] }
            );
        }
    }

    #[test]
    fn shared_pool_level_maps_never_alias_ids_across_concurrent_regions() {
        use std::sync::{Arc, atomic::AtomicI32};
        let pool = Arc::new(AtomicI32::new(10));
        let region_a = LevelMaps {
            states: RefCell::new(HashMap::from([(7, (false, 0))])),
            next_id: Cell::new(11),
            pool: Some(Arc::clone(&pool)),
            made: RefCell::new(Vec::new()),
        };
        let region_b = LevelMaps {
            states: RefCell::new(HashMap::from([(7, (false, 0))])),
            next_id: Cell::new(11),
            pool: Some(Arc::clone(&pool)),
            made: RefCell::new(Vec::new()),
        };
        let id_a1 = region_a.derive(7, true).unwrap();
        let id_b1 = region_b.derive(7, false).unwrap();
        let id_a2 = region_a.derive(7, true).unwrap();
        let id_b2 = region_b.derive(7, false).unwrap();
        let mut ids = vec![id_a1, id_b1, id_a2, id_b2];
        ids.sort_unstable();
        assert_eq!(ids, vec![11, 12, 13, 14]);
    }

    #[test]
    #[ignore = "daily"]
    fn crafting_map_takes_use_real_saved_maps() {
        use horizon_client::menu::{Env, Input, Kind, Menu};
        super::super::native_entity_refs::tests::with_game(|game| {
            for mode in [Input::Swap, Input::Pickup, Input::QuickMove] {
                let source = game.new_map_id(MapData::fresh(4.5, 4.5, 0, "minecraft:overworld"));
                let mut input = ItemStack::new("minecraft:filled_map", 1);
                input.data_mut().map_id = Some(source);
                let maps = game.level_maps([&input]);
                let env = Env {
                    maps: Some(&maps),
                    ..game.menu_env()
                };
                let mut menu = Menu::new(Kind::Crafting);
                for i in [1, 2, 3, 4, 6, 7, 8, 9] {
                    menu.set_slot(&env, i, Some(ItemStack::new("minecraft:paper", 1)));
                }
                menu.set_slot(&env, 5, Some(input));
                let preview = menu.slot(0).expect("real scaling recipe admitted");
                assert_eq!(preview.data().and_then(|d| d.map_id), Some(source));
                assert_eq!(preview.data().and_then(|d| d.map_post_processing), Some(1));
                menu.click(&env, 0, if mode == Input::Swap { 2 } else { 0 }, mode)
                    .unwrap();
                let output = match mode {
                    Input::Swap => menu.player_item(2),
                    Input::Pickup => menu.carried.as_ref(),
                    _ => menu.player_item(8),
                }
                .expect("crafted map remains present");
                assert_eq!(output.count, 1);
                assert_eq!(output.data().and_then(|d| d.map_id), Some(source + 1));
                assert_eq!(output.data().and_then(|d| d.map_post_processing), None);
                assert!((1..10).all(|i| menu.slot(i).is_none()));
                game.register_made_maps(maps);
                let original = game.map(source).unwrap();
                assert_eq!((original.scale, original.center), (0, [0, 0]));
                drop(original);
                let derived = game.map(source + 1).unwrap();
                assert_eq!((derived.scale, derived.center), (1, [64, 64]));
            }
        });
    }

    use super::*;
    use crate::game::maps::{Decoration, Key};

    fn close(a: [[f32; 2]; 4], b: [[f32; 2]; 4]) {
        for (a, b) in a.iter().zip(&b) {
            assert!(
                (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4,
                "{a:?} {b:?}"
            );
        }
    }

    #[test]
    fn the_preview_skips_what_an_item_frame_skips() {
        // GuiGraphicsExtractor.map: `if (decoration.renderOnFrame)`.
        assert!(!shown_on_frame("map/decorations/player"));
        assert!(!shown_on_frame("map/decorations/red_marker"));
        assert!(shown_on_frame("map/decorations/frame"));
        assert!(shown_on_frame("map/decorations/red_x"));
    }

    #[test]
    fn map_markers_sit_on_the_preview_like_on_a_held_map() {
        let player = |x, y, rot| Decoration {
            sprite: "map/decorations/player",
            x,
            y,
            rot,
            name: None,
            key: Key::Remote,
        };
        // The centre, facing north: 8 map pixels wide, nudged by (-0.5, 0.5).
        close(
            decoration_corners(&player(0, 0, 0), 0.0, 0.0, 1.0),
            [[59.5, 68.5], [67.5, 68.5], [67.5, 60.5], [59.5, 60.5]],
        );
        // A quarter turn (rotation 4 of 16) turns the quad about its marker.
        close(
            decoration_corners(&player(0, 0, 4), 0.0, 0.0, 1.0),
            [[59.5, 59.5], [59.5, 67.5], [67.5, 67.5], [67.5, 59.5]],
        );
        // The preview's offset and scale apply after: the top-left corner
        // marker on the 0.45 preview at (71, 17).
        close(
            decoration_corners(&player(-128, -128, 0), 71.0, 17.0, 0.45),
            [
                [71.0 - 4.5 * 0.45, 17.0 + 4.5 * 0.45],
                [71.0 + 3.5 * 0.45, 17.0 + 4.5 * 0.45],
                [71.0 + 3.5 * 0.45, 17.0 - 3.5 * 0.45],
                [71.0 - 4.5 * 0.45, 17.0 - 3.5 * 0.45],
            ],
        );
    }
}
