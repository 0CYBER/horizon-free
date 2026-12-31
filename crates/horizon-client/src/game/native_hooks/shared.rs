#[path = "shared/book_screen.rs"]
mod book_screen;
#[path = "shared/item_fallthrough.rs"]
mod item_fallthrough;
#[path = "shared/loot.rs"]
mod loot;

use super::screen_build::ObservedScreen;
use crate::game::api_values::{TryIntoApi, TryIntoEngine};
use horizon_client::containers::ModBlockEntity as EngineBlockEntity;
use screen_chars::chars_to_type;

struct ContentsChangedGuard<'a, 'game> {
    game: &'a mut Game<'game>,
}

impl Drop for ContentsChangedGuard<'_, '_> {
    fn drop(&mut self) {
        self.game.contents_changing.pop();
    }
}

#[path = "shared/screen_view.rs"]
mod screen_view;
use screen_view::screen_view_with_id;

/// What `decide_screen` says the hooks answered to a change of screen.
enum ScreenDecision {
    /// The change goes ahead.
    Open,
    /// `Cancel`: the current screen stays.
    Keep,
    /// `ModScreen`: this mod's own screen opens instead.
    ModScreen(&'static str),
    /// `Vanilla(target)`: this vanilla screen opens instead.
    Vanilla(mod_api::ScreenTarget, &'static str),
}

/// What the mods said to a block about to be placed (`entity_place`).
#[derive(Debug)]
pub(in crate::game) enum PlacementReview {
    /// No mod listens.
    Unasked,
    /// A mod listens, and there was no placement to show it.
    Nothing,
    /// A mod canceled it.
    Canceled,
    /// The mods let this one be placed.
    Reviewed(horizon_world::level::ReviewedPlacement),
}

fn observed_overlay_id(overlays: &[(bool, &'static str)]) -> Option<&'static str> {
    overlays.iter().find_map(|(open, id)| open.then_some(*id))
}

fn subtree_has_handler(
    tree: &horizon_client::command::Dispatcher,
    start: usize,
    handler: &str,
) -> bool {
    let mut stack = vec![start];
    let mut visited = std::collections::HashSet::new();
    while let Some(node) = stack.pop() {
        if !visited.insert(node) {
            continue;
        }
        let entry = &tree.nodes[node];
        if entry.command == Some(handler) {
            return true;
        }
        stack.extend(entry.children.iter().copied());
    }
    false
}

/// Whether `command` targets a registered client mod command whose permission level exceeds
/// `registries.permission`: a player below that level neither completes nor runs it.
pub(in crate::game) fn client_command_withheld_in(
    tree: &horizon_client::command::Dispatcher,
    registries: &mut horizon_client::command::Registries,
    command: &str,
) -> bool {
    let level = registries.permission;
    if level >= 4 || tree.parse(command, registries).executable().is_ok() {
        return false;
    }
    registries.permission = 4;
    let elevated = tree.parse(command, registries);
    registries.permission = level;
    if elevated
        .executable()
        .is_ok_and(|(_, id)| id == horizon_client::command::MOD_COMMAND)
    {
        return true;
    }
    elevated.context.nodes.iter().any(|&(node, _)| {
        tree.nodes[node].permission > level
            && subtree_has_handler(tree, node, horizon_client::command::MOD_COMMAND)
    })
}

include!("shared/screen_lifecycle.rs");

/// `Level.setBlock`'s flags, for the `native_set_block_property` helpers:
/// `flags::UPDATE_CLIENTS` as a vanilla crop grows, `flags::UPDATE_ALL` as a
/// furnace sets its `lit`.
pub(super) use horizon_world::level::flags;

/// A mod's camera (`native_camera_pose`): each value that isn't finite keeps vanilla's from `view`.
fn posed_camera(
    view: (glam::DVec3, f32, f32),
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> (glam::DVec3, f32, f32) {
    let position = std::array::from_fn(|i| {
        if position[i].is_finite() {
            position[i]
        } else {
            view.0[i]
        }
    });
    (
        glam::DVec3::from_array(position),
        if yaw.is_finite() { yaw } else { view.1 },
        if pitch.is_finite() { pitch } else { view.2 },
    )
}

/// A mod's camera roll (`native_camera_roll`), in degrees, within a turn (-360 to 360): one that
/// isn't finite is none. Every reader (the view, the billboards, the name tags) then turns by
/// the same small angle, where a huge one would round differently in each. Neither bounded nor
/// scaled by Distortion Effects, unlike a shake: it is the camera's pose.
fn posed_roll(roll: f32) -> f32 {
    let turn = if roll.is_finite() { roll % 360.0 } else { 0.0 };
    // -0 (a whole number of turns the other way) is no roll, as 0.
    if turn == 0.0 { 0.0 } else { turn }
}

/// The largest turn a shake gives, in degrees, on each axis.
const SHAKE_MAX_DEGREES: f32 = 10.0;
/// The largest offset a shake gives, in blocks, along each axis.
const SHAKE_MAX_OFFSET: f32 = 0.5;

use camera_pose::bounded_shake;
pub(super) use camera_pose::hand_pose_matrix;

/// The pose a bounded shake multiplies into the projection, after the view
/// bobbing: the offset, then roll, pitch and yaw.
fn shake_pose(shake: Shake) -> glam::Mat4 {
    let [x, y, z] = shake.offset;
    glam::Mat4::from_translation(glam::Vec3::new(-x, -y, -z))
        * glam::Mat4::from_rotation_z(shake.roll.to_radians())
        * glam::Mat4::from_rotation_x(shake.pitch.to_radians())
        * glam::Mat4::from_rotation_y(shake.yaw.to_radians())
}

/// The mappings `mapping` answers for, with the key their default
/// binding is (none: a mouse button, attack or use).
const MAPPINGS: [(&str, Option<KeyCode>); 9] = [
    ("key.forward", Some(KeyCode::KeyW)),
    ("key.left", Some(KeyCode::KeyA)),
    ("key.back", Some(KeyCode::KeyS)),
    ("key.right", Some(KeyCode::KeyD)),
    ("key.jump", Some(KeyCode::Space)),
    ("key.sneak", Some(KeyCode::ShiftLeft)),
    ("key.sprint", Some(KeyCode::ControlLeft)),
    ("key.attack", None),
    ("key.use", None),
];

/// The Post a mouse input owes once the screen has handled it, built when
/// its Pre let the input through (`Game::screen_mouse_post`).
pub(super) enum ScreenMousePost {
    Button { button: i32, pressed: bool },
    Scroll([f64; 2]),
    Drag { button: i32, delta: [f32; 2] },
}

/// What a drag's Pre decided (`Game::screen_mouse_dragged`).
pub(super) enum ScreenMousePre {
    /// No screen hook ran: no drag, a synthetic move or no screen open.
    NotFired,
    Canceled,
    Passed(ScreenMousePost),
}

/// What a `ScreenEvent.CharacterTyped.Pre` leaves of `text`, given `canceled`
/// (whether a hook cancelled character `c`): the cancelled printable
/// characters are gone and every other character stays, control characters
/// included — a text box reads Backspace, Delete or Escape as keys and vanilla
/// fires no `charTyped` for them, so they are never offered to the hook.
/// `None` when nothing is left to type.
fn screen_text_hooked(text: &str, mut canceled: impl FnMut(char) -> bool) -> Option<String> {
    let mut left = String::with_capacity(text.len());
    for c in text.chars() {
        if !c.is_control() && canceled(c) {
            continue;
        }
        left.push(c);
    }
    if left.is_empty() && !text.is_empty() {
        return None;
    }
    Some(left)
}

include!("shared/screen_input_and_packets.rs");
include!("shared/damage_and_level_writes.rs");
include!("shared/gameplay_and_containers.rs");

impl Game<'_> {
    /// The menu type of the mod container at `key`, if it has one.
    pub(super) fn mod_menu_at(&self, key: Pos) -> Option<&'static str> {
        let state = self.world.block(key.0, key.1, key.2).0;
        let c = self.world.block_entities.mod_container(state)?;
        mod_menu(c.menu.as_deref()?).map(|(menu, _)| menu)
    }
    /// A data slot of window `window`'s menu (`ContainerSetData`); false
    /// when no mod screen is open for that window. One covered by another
    /// screen takes it too: the host does not send the value again.
    pub(super) fn native_screen_data(&mut self, window: i32, id: i16, value: i16) -> bool {
        self.mod_screen
            .as_mut()
            .is_some_and(|s| s.set_short(window, id, value))
    }
    /// `horizon:menu_data`, before its menu's `ContainerSetData` shorts: the
    /// open mod screen's changed data slots whole, all set here at once, sent
    /// when more than one changed or one is, or was, outside a short.
    pub(super) fn receive_menu_data(&mut self, data: &[u8]) {
        let Ok(values) = horizon_protocol::menu_data::decode(data) else {
            log::debug!("Horizon: a bad menu data payload");
            return;
        };
        let Some(screen) = self.mod_screen.as_mut() else {
            return;
        };
        for (id, value) in values.slots {
            if !screen.set_data(values.window, id as i16, value) {
                return;
            }
        }
    }
    /// Where the open mod screen puts container slot `slot`.
    pub(super) fn native_screen_slot(&self, slot: usize) -> Option<(f32, f32)> {
        let s = self.shown_native_screen()?;
        s.screen.slots.get(slot)?.as_ref().map(|s| (s[0], s[1]))
    }
    /// The container slots the open mod screen shows (300.. ids), plus
    /// the equipment slots it places (560..564 the armour, 564 the off hand).
    pub(super) fn native_screen_slots(&self) -> Option<Vec<usize>> {
        let s = self.shown_native_screen()?;
        let shown = s.screen.slots.iter().enumerate();
        let mut out: Vec<usize> = shown
            .filter(|(_, p)| p.is_some())
            .map(|(i, _)| 300 + i)
            .collect();
        let [armor, offhand] = s.equipment;
        if armor.is_some() {
            out.extend(560..564);
        }
        out.extend(offhand.map(|_| 564));
        Some(out)
    }
    /// How many of those slots `native_screen_slots` lists, without building
    /// it (`Game::slot_count` asks every frame).
    pub(super) fn native_screen_slot_count(&self) -> Option<usize> {
        let s = self.shown_native_screen()?;
        let [armor, offhand] = s.equipment;
        Some(
            s.screen.slots.iter().filter(|p| p.is_some()).count()
                + if armor.is_some() { 4 } else { 0 }
                + usize::from(offhand.is_some()),
        )
    }
    /// Top-left of the armour column on the open mod screen, when the menu
    /// declares `player_equipment` and it shows them.
    pub(super) fn native_screen_armor(&self) -> Option<(f32, f32)> {
        let [x, y] = self.shown_native_screen()?.equipment[0]?;
        Some((x, y))
    }
    /// Top-left of the off-hand slot on the open mod screen, when the menu
    /// declares `player_equipment` and it shows it.
    pub(super) fn native_screen_offhand(&self) -> Option<(f32, f32)> {
        let [x, y] = self.shown_native_screen()?.equipment[1]?;
        Some((x, y))
    }
    /// The first row of the player's inventory on the open mod screen.
    pub(super) fn native_screen_inventory_y(&self) -> Option<f32> {
        self.shown_native_screen().map(|s| s.screen.inventory_y)
    }
    /// The open mod screen's inventory's left column.
    pub(super) fn native_screen_inventory_x(&self) -> Option<f32> {
        self.shown_native_screen().map(|s| s.screen.inventory_x)
    }
    /// The open mod screen's width.
    pub(super) fn native_screen_width(&self) -> Option<f32> {
        self.shown_native_screen().map(|s| s.screen.width)
    }
    /// The open mod screen: a plain panel with its slots' frames, the mod's
    /// drawing over it, then the title and the inventory's label. False when
    /// none is showing.
    pub(super) fn draw_native_screen(&self, batch: &mut HudBatch, ox: f32, oy: f32) -> bool {
        let Some(s) = self.shown_native_screen() else {
            return false;
        };
        let atlas = &self.gui.atlas;
        if !s.screen.own_background {
            let (w, h) = (s.screen.width, s.screen.height);
            batch.fill(atlas, ox, oy, w, h, rgba(0, 0, 0, 255));
            batch.fill(
                atlas,
                ox + 1.0,
                oy + 1.0,
                w - 2.0,
                h - 2.0,
                rgba(198, 198, 198, 255),
            );
            let container = self.native_screen_slots().unwrap_or_default();
            for i in (0..36).chain(container) {
                let (x, y) = self.slot_position(i);
                let (x, y) = (ox + x - 1.0, oy + y - 1.0);
                batch.fill(atlas, x, y, 18.0, 18.0, rgba(55, 55, 55, 255));
                batch.fill(
                    atlas,
                    x + 1.0,
                    y + 1.0,
                    17.0,
                    17.0,
                    rgba(255, 255, 255, 255),
                );
                batch.fill(
                    atlas,
                    x + 1.0,
                    y + 1.0,
                    16.0,
                    16.0,
                    rgba(139, 139, 139, 255),
                );
            }
        }
        if let Some(block) = &s.block {
            self.native_screen_draw(block, &s.data, batch, [ox, oy]);
            self.native_screen_draw_v2(block, &s.data, batch, [ox, oy], s.pos());
        } else if let Some(menu) = self.remote_menu_type() {
            self.native_menu_screen_draw(menu, &s.data, batch, [ox, oy]);
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        if s.screen.own_labels {
            return true;
        }
        let grey = rgba(64, 64, 64, 255);
        if let Some(title) = self.remote_menu_title() {
            batch.text_styled(atlas, &title, ox + 8.0, oy + 6.0, grey, false);
        }
        let inventory = self.translate_with_fallback("container.inventory", "Inventory");
        let label_y = oy + s.screen.inventory_y - 11.0;
        batch.text(atlas, &inventory, ox + 8.0, label_y, grey, false);
        true
    }
    /// Puts back a mod block entity taken out for a call, unless the call
    /// removed or replaced it, with what its `setChanged` does.
    pub(super) fn put_back_mod_block_entity(
        &mut self,
        pos: Pos,
        taken: EngineBlockEntity,
        items: &[Option<ItemStack>],
    ) {
        if let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&pos)
            && m.id().is_empty()
        {
            let moved = taken.items != items;
            **m = taken;
            // BlockEntity.setChanged: the next save writes its chunk, and
            // comparators read a container whose items changed.
            self.world.mark_dirty((pos.0 >> 4, pos.2 >> 4));
            if moved {
                self.container_changed(pos);
            }
        } else {
            self.drop_unreturned_tick_contents(pos, taken);
        }
    }
    /// Menu button `id` on mod menu `menu` (`clickMenuButton`), with optional
    /// block entity at `block_pos` (only for `Slots::Block`, never borrowed via
    /// an optional `context.pos` on a blockless menu) and the acting player's
    /// cursor stack (`carried`, read and written).
    pub(super) fn mod_menu_button(
        &mut self,
        menu: &str,
        block_pos: Option<Pos>,
        context: mod_api::item::menu::MenuButtonClickContext,
        carried: &mut Option<ItemStack>,
        valid: impl FnOnce(&Self) -> bool,
    ) {
        let Some(pos) = block_pos else {
            self.api_menu_button(menu, &context, None, carried, None, valid);
            return;
        };
        if self.mod_menu_at(pos) != Some(menu) {
            return;
        }
        let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&pos) else {
            return;
        };
        if m.id().is_empty() {
            return;
        }
        let mut taken = std::mem::take(&mut **m);
        let items = taken.items.clone();
        let legacy = mod_api::item::menu::MenuButtonContext {
            player: context.player,
            player_entity_id: context.player_entity_id,
            pos: [pos.0, pos.1, pos.2],
            id: context.id,
        };
        self.api_menu_button(
            menu,
            &context,
            Some(&mut taken),
            carried,
            Some(&legacy),
            valid,
        );
        self.put_back_mod_block_entity(pos, taken, &items);
    }
    fn native_screen_cursor(&self, batch: &HudBatch) -> [f32; 2] {
        let (ox, oy) = self.inventory_origin(batch);
        let (x, y) = self.cursor.input();
        [x - ox, y - oy]
    }
    /// The cursor from the open mod screen's top left, with its block and
    /// data, for its press and tooltip hooks.
    fn native_screen_at(&self) -> Option<(String, Vec<i32>, [f32; 2])> {
        let s = self.shown_native_screen()?;
        let block = s.block.as_ref()?;
        let batch = self.batch_for_size()?;
        let at = self.native_screen_cursor(&batch);
        Some((block.clone(), s.data.clone(), at))
    }
    /// A press on the open mod screen's own button (`native_screen_click`)
    /// goes to the server as a menu button click (true).
    pub(super) fn native_screen_press(&mut self, right: bool) -> bool {
        if self.mod_screen.is_none() {
            return false;
        }
        let Some(batch) = self.batch_for_size() else {
            return false;
        };
        let Some(button) = self.native_screen_button(&batch, right) else {
            return false;
        };
        // No menu open: the click still sounds.
        let _ = self.remote_button_click(button);
        self.audio.play_button_click();
        true
    }
    /// The open mod screen's tooltip under the cursor.
    pub(super) fn draw_native_screen_tooltip(&mut self, batch: &mut HudBatch) {
        let (x, y) = self.cursor.pixel();
        let lines: Vec<(horizon_client::text::Text, u32)> = self
            .native_screen_tooltip_lines(batch)
            .into_iter()
            .map(|l| (horizon_client::text::Text::literal(l), u32::MAX))
            .collect();
        self.draw_tooltip_lines(batch, &lines, x, y);
    }
    /// Options > Mods' rows for loaded code mods, after the content-only rows.
    pub(super) fn list_native_mods(&mut self) {
        let declarations = mod_api::__private::key_mappings();
        let registered =
            super::mods::collect_key_mappings(self.options.execution_role, &declarations);
        let native = self.mods.native.clone();
        // Wasm proxies are installed in the same dispatch table as native mods. Their rows
        // need the same live switch and settings page, not a frozen content-only toggle.
        let mut rows: Vec<_> = self
            .settings
            .mods
            .installed
            .iter()
            .filter(|row| {
                mod_api::__private::mod_index(&row.id).is_some()
                    && !native.built().iter().any(|m| m.id == row.id)
            })
            .cloned()
            .collect();
        rows.extend(native.packages().iter().map(|package| {
            let m = &package.manifest;
            if !m.default_enabled {
                self.settings.mods.default_off.insert(m.id.clone());
            }
            super::mods::list_package_info(&mut self.settings.mods.info, m, package.icon.as_ref());
            Installed {
                id: m.id.clone(),
                title: [m.name.as_str(), " ", m.version.as_str()].concat(),
                description: m.description.clone(),
                problem: None,
                dev: false,
                native: None,
            }
        }));
        let refused: Vec<_> = (native.refused().iter())
            .map(|package| {
                let m = &package.manifest;
                super::mods::list_package_info(
                    &mut self.settings.mods.info,
                    m,
                    package.icon.as_ref(),
                );
                Installed {
                    id: m.id.clone(),
                    title: [m.name.as_str(), " ", m.version.as_str()].concat(),
                    description: m.description.clone(),
                    problem: crate::entry::code_refusal(&m.id).map(|why| {
                        horizon_client::lang::tr("horizon.mods.screen.not_loaded", &[&why])
                    }),
                    dev: false,
                    native: None,
                }
            })
            .collect();
        self.settings
            .mods
            .installed
            .retain(|row| !(rows.iter().chain(&refused)).any(|code| code.id == row.id));
        self.settings.mods.installed.extend(refused);
        for mut row in rows {
            let settings = self.native_page_settings(&row.id);
            let mappings: Vec<KeyMapping> = registered
                .iter()
                .filter(|(owner, _)| *owner == row.id)
                .map(|(_, k)| KeyMapping {
                    id: k.id.clone(),
                    label: k.label.clone(),
                    key: k.key.clone(),
                    modifiers: k.modifiers.bits,
                    context: crate::game::api_values::TryIntoEngine::try_into_engine(
                        &k.context,
                        &(),
                    )
                    .unwrap(),
                    category: k.category.clone(),
                })
                .collect();
            row.native = Some(NativePage { mappings, settings });
            self.settings.mods.installed.push(row);
        }
    }
    /// The settings mod `mod_id` registered, with their kept values, as its page shows them.
    fn native_page_settings(&self, mod_id: &str) -> Vec<NativeSetting> {
        mod_api::__private::settings()
            .iter()
            .filter(|(owner, _)| *owner == mod_id)
            .map(|(_, spec)| {
                let kept = self.stored_setting(mod_id, &spec.key);
                let value = match (&spec.kind, spec.read(kept.as_deref())) {
                    (_, mod_api::SettingValue::Toggle(on)) => NativeSettingValue::Toggle(on),
                    (
                        mod_api::SettingKind::Choice { options, .. },
                        mod_api::SettingValue::Choice(index),
                    ) => NativeSettingValue::Choice {
                        options: options.clone(),
                        index,
                    },
                    (
                        mod_api::SettingKind::Range { min, max, step, .. },
                        mod_api::SettingValue::Range(value),
                    ) => NativeSettingValue::Range {
                        min: *min,
                        max: *max,
                        step: *step,
                        value,
                    },
                    (_, mod_api::SettingValue::Color(rgb)) => NativeSettingValue::Color(rgb),
                    (mod_api::SettingKind::TextLine { max_len, .. }, _) => {
                        NativeSettingValue::Text {
                            value: spec
                                .read_text(self.whole_setting(mod_id, &spec.key).as_deref())
                                .unwrap_or_default(),
                            max_len: *max_len,
                        }
                    }
                    (mod_api::SettingKind::TextList { max_len, .. }, _) => {
                        NativeSettingValue::TextList {
                            values: spec
                                .read_text_list(self.whole_setting(mod_id, &spec.key).as_deref())
                                .unwrap_or_default(),
                            max_len: *max_len,
                            most: mod_api::SETTING_LIST_MAX,
                        }
                    }
                    _ => NativeSettingValue::Toggle(false),
                };
                NativeSetting {
                    key: spec.key.clone(),
                    label: spec.label.clone(),
                    tooltip: spec.tooltip.clone(),
                    value,
                    category: mod_api::__private::setting_category(mod_id, &spec.key),
                    show_when: mod_api::__private::setting_visibility(mod_id, &spec.key).map(
                        |(when_key, value)| NativeSettingVisibility {
                            key: when_key,
                            value,
                        },
                    ),
                }
            })
            .collect()
    }
    /// Setting `j` of native mod `i`'s page (its index in Options > Mods) changed on the page:
    /// kept as the mod registered it, then the mod is told (`setting_changed`).
    pub(super) fn native_setting_event(&mut self, i: usize, j: usize) {
        let Some(row) = self.settings.mods.installed.get(i) else {
            return;
        };
        let Some(setting) = row.native.as_ref().and_then(|page| page.settings.get(j)) else {
            return;
        };
        let (id, key) = (row.id.clone(), setting.key.clone());
        let spec = mod_api::__private::setting(&id, &key);
        let kept = spec.and_then(|spec| match &setting.value {
            NativeSettingValue::Toggle(on) => spec.store(mod_api::SettingValue::Toggle(*on)),
            NativeSettingValue::Choice { index, .. } => {
                spec.store(mod_api::SettingValue::Choice(*index))
            }
            NativeSettingValue::Range { value, .. } => {
                spec.store(mod_api::SettingValue::Range(*value))
            }
            NativeSettingValue::Color(rgb) => spec.store(mod_api::SettingValue::Color(*rgb)),
            NativeSettingValue::Text { value, .. } => spec.store_texts(std::slice::from_ref(value)),
            NativeSettingValue::TextList { values, .. } => spec.store_texts(values),
        });
        let text = matches!(
            setting.value,
            NativeSettingValue::Text { .. } | NativeSettingValue::TextList { .. }
        );
        let Some(kept) = kept else {
            // A list too long to keep: the page goes back to what is kept.
            if text {
                self.native_settings_refresh(i);
            }
            return;
        };
        if self.store_setting(&id, &key, &kept) {
            self.native_setting_changed(&id, &key);
        }
        // The mod may have rewritten the value on hearing of it, or the write failed: the page
        // shows what is kept, so the next edit starts from that.
        if text {
            self.native_settings_refresh(i);
        }
    }
    /// Native mod `i`'s page opened: its settings' kept values read again.
    pub(super) fn native_settings_refresh(&mut self, i: usize) {
        let Some(id) = self.settings.mods.installed.get(i).map(|m| m.id.clone()) else {
            return;
        };
        let settings = self.native_page_settings(&id);
        let row = self.settings.mods.installed.get_mut(i);
        if let Some(page) = row.and_then(|m| m.native.as_mut()) {
            page.settings = settings;
        }
    }
    /// A client mod's command (the `command` hook); a server never asks.
    ///
    /// A registered client command whose usage requires a higher permission level than the local
    /// player's (`ui.registries.permission`) is withheld so it falls through to the server as an
    /// unknown command would.
    pub(super) fn client_mod_command(&mut self, command: &str) -> bool {
        if self.lan_acting.is_some() {
            return false;
        }
        if self.client_command_withheld(command) {
            return false;
        }
        let mut ran = false;
        self.native_command(command, &mut ran);
        ran
    }

    fn client_command_withheld(&mut self, command: &str) -> bool {
        if self.ui.registries.permission >= 4 {
            return false;
        }
        if let Some(remote) = self.remote.as_ref() {
            return client_command_withheld_in(&remote.chat_tree, &mut self.ui.registries, command);
        }
        if !mod_api::__private::listened(mod_api::HookId::RegisterClientCommands) {
            return false;
        }
        // The tree `chat_tree_for(None)` kept when it was built for this connection's start,
        // so a submission checks the level without re-asking the mods each time.
        let tree = match &self.local_chat_tree {
            Some(tree) => tree.clone(),
            None => self.chat_tree_for(None),
        };
        client_command_withheld_in(&tree, &mut self.ui.registries, command)
    }
    /// The zoom in effect while playing (a native mod's); the spyglass's own
    /// view wins.
    pub(super) fn native_zoom_now(&self) -> Option<mod_api::Zoom> {
        if !self.playing() || self.scoping() {
            return None;
        }
        let mut zoom = None;
        self.native_zoom(&mut zoom);
        // As the WebAssembly runtime clamped a mod's zoom.
        let z = zoom?;
        let factor = finite(z.factor, 1.0, 10.0);
        (factor > 1.0).then_some(mod_api::Zoom {
            factor,
            smooth: z.smooth,
            turn: if z.turn.is_finite() {
                z.turn.clamp(0.05, 1.0)
            } else {
                1.0
            },
        })
    }
    /// The pose of native mods' camera shake in this frame (`native_camera_shake`),
    /// none while not playing.
    pub(super) fn native_shake_matrix(&self, partial: f32) -> glam::Mat4 {
        if !self.playing() {
            return glam::Mat4::IDENTITY;
        }
        let mut shake = Shake::default();
        self.native_camera_shake(partial, &mut shake);
        if shake == Shake::default() {
            return glam::Mat4::IDENTITY;
        }
        shake_pose(bounded_shake(shake, self.screen_effect_scale()))
    }

    /// The camera native mods draw this frame from (`native_camera_pose`), starting from
    /// `view`, vanilla's position, yaw and pitch.
    pub(super) fn native_camera_pose_now(
        &mut self,
        partial: f32,
        view: (glam::DVec3, f32, f32),
    ) -> (glam::DVec3, f32, f32) {
        let (mut position, mut yaw, mut pitch) = (view.0.to_array(), view.1, view.2);
        self.native_camera_pose(partial, &mut position, &mut yaw, &mut pitch);
        let posed = posed_camera(view, position, yaw, pitch);
        let posed = if self.apply_requested_camera_type()
            && let Some(refreshed) = self.camera_view(partial)
        {
            // Refresh vanilla components, not the listener's explicit overrides.
            (
                if posed.0 == view.0 {
                    refreshed.0
                } else {
                    posed.0
                },
                if posed.1 == view.1 {
                    refreshed.1
                } else {
                    posed.1
                },
                if posed.2 == view.2 {
                    refreshed.2
                } else {
                    posed.2
                },
            )
        } else {
            posed
        };
        if let Some(camera) = self.control_camera {
            return (
                glam::DVec3::new(camera.position.x, camera.position.y, camera.position.z),
                camera.yaw,
                camera.pitch,
            );
        }
        posed
    }

    /// The roll native mods draw this frame with (`native_camera_roll`), in degrees about
    /// the view direction; 0 when no mod rolls it.
    pub(super) fn native_camera_roll_now(&self, partial: f32) -> f32 {
        let mut roll = 0.0;
        self.native_camera_roll(partial, &mut roll);
        posed_roll(roll)
    }

    /// What native mods hand shader packs in this frame (`native_shader_params`),
    /// with values that aren't finite as 0.
    pub(super) fn native_shader_params_now(&self, partial: f32) -> [[f32; 4]; 8] {
        let mut params = [[0.0; 4]; 8];
        self.native_shader_params(partial, &mut params);
        finite_params(params)
    }
    /// The minimap a native mod shows.
    pub(super) fn native_minimap_now(&self) -> Option<mod_api::Minimap> {
        let mut minimap = None;
        self.native_minimap(&mut minimap);
        minimap.map(|m| mod_api::Minimap {
            size: finite(m.size, 16.0, 256.0),
            blocks_per_pixel: finite(m.blocks_per_pixel, 0.5, 4.0),
            ..m
        })
    }
    /// Markers native mods put on the minimap this frame.
    pub(super) fn native_minimap_markers_now(&self) -> Vec<mod_api::MinimapMarker> {
        let mut markers = Vec::new();
        self.native_minimap_markers(&mut markers);
        markers
    }
}

/// `ContainerOpenersCounter.CHECK_TICK_DELAY` for mod containers.
const MOD_CONTAINER_RECHECK_TICKS: i64 = 5;

/// Updates the tracked opener count for a mod container immediately on
/// open/close (`ContainerOpenersCounter.incrementOpeners` /
/// `decrementOpeners`). Returns `Some((previous, count))` when the count
/// changed.
pub(super) fn mod_container_opener_delta(
    viewers: &mut std::collections::HashMap<(&'static str, (i32, i32, i32)), (u32, i64)>,
    dim: &'static str,
    pos: (i32, i32, i32),
    open: bool,
    game_time: i64,
) -> Option<(u32, u32)> {
    if open {
        let next_recheck = game_time + MOD_CONTAINER_RECHECK_TICKS;
        let entry = viewers.entry((dim, pos)).or_insert((0, next_recheck));
        let previous = entry.0;
        let count = previous.checked_add(1)?;
        entry.0 = count;
        if previous == 0 {
            entry.1 = next_recheck;
        }
        Some((previous, count))
    } else {
        let entry = viewers.get_mut(&(dim, pos))?;
        let previous = entry.0;
        if previous == 0 {
            viewers.remove(&(dim, pos));
            return None;
        }
        let count = previous - 1;
        if count == 0 {
            viewers.remove(&(dim, pos));
        } else {
            entry.0 = count;
        }
        Some((previous, count))
    }
}

/// Reconciles one due mod container entry during
/// `ContainerOpenersCounter.recheckOpeners`. Reschedules 5 ticks ahead while
/// `actual > 0`, removes the entry at 0, and returns `Some((previous, actual))`
/// only when the count changed.
pub(super) fn mod_container_recheck_entry(
    viewers: &mut std::collections::HashMap<(&'static str, (i32, i32, i32)), (u32, i64)>,
    dim: &'static str,
    pos: (i32, i32, i32),
    actual: u32,
    game_time: i64,
) -> Option<(u32, u32)> {
    let &(previous, _) = viewers.get(&(dim, pos))?;
    if actual == 0 {
        viewers.remove(&(dim, pos));
    } else {
        viewers.insert(
            (dim, pos),
            (actual, game_time + MOD_CONTAINER_RECHECK_TICKS),
        );
    }
    (actual != previous).then_some((previous, actual))
}

impl Game<'_> {
    /// Deliver a non-repeat key press to the native panel.
    pub(super) fn native_panel_key_event(&mut self, key: KeyCode, pressed: bool, repeat: bool) {
        if pressed
            && !repeat
            && let Some(name) = keybinds::key_name(key)
        {
            self.native_panel_key(name);
        }
    }
    pub(super) fn track_drag_button(&mut self, button: MouseButton, pressed: bool) {
        // Any release ends the drag, as vanilla's `MouseHandler.onButton` clears `activeButton`:
        // left down, right down, left up sends no drag while right is still held.
        self.drag_button = pressed.then_some(button);
    }
    pub(super) fn screen_mouse_dragged(
        &self,
        previous: super::GuiPointer,
        metrics: super::GuiMetrics,
    ) -> ScreenMousePre {
        if !self.screen_mouse_hooks_input() || self.cursor.position == previous.position {
            return ScreenMousePre::NotFired;
        }
        let button = if self.pad_synthetic_input() {
            if self.pad.menu.held[1] {
                Some(MouseButton::Right)
            } else {
                self.pad.menu.held[0].then_some(MouseButton::Left)
            }
        } else {
            self.drag_button
                .filter(|b| self.physical_buttons.contains(b))
        };
        let Some(button) = button else {
            return ScreenMousePre::NotFired;
        };
        let Some(screen) = self.screen_view_now() else {
            return ScreenMousePre::NotFired;
        };
        let button = super::glfw_button(button);
        let delta = metrics.drag_delta(previous, self.cursor);
        let mut canceled = false;
        self.native_screen_mouse_dragged_pre(
            &screen,
            button,
            delta,
            super::glfw_modifiers(self.modifiers),
            &mut canceled,
        );
        if canceled {
            ScreenMousePre::Canceled
        } else {
            // The pointer-motion notification waits for the caller's
            // container gate (`screen_pointer_motion_drag`), so a drag a
            // container listener cancels notifies no observers.
            ScreenMousePre::Passed(ScreenMousePost::Drag { button, delta })
        }
    }
    /// Hover motion's Pre: no button held, same gates as the drag Pre.
    /// Cancel skips screen motion handlers; the cursor keeps its new
    /// position either way. Motion that passes also reaches the
    /// `screen_pointer_motion` listeners.
    pub(super) fn screen_mouse_moved_canceled(
        &self,
        previous: super::GuiPointer,
        metrics: super::GuiMetrics,
    ) -> bool {
        if !self.screen_mouse_hooks_input() || self.cursor.position == previous.position {
            return false;
        }
        let held = if self.pad_synthetic_input() {
            self.pad.menu.held[0] || self.pad.menu.held[1]
        } else {
            // Any held button, not only the active drag button: a release
            // clears `drag_button` while another button stays held, and
            // that movement is not hover.
            !self.physical_buttons.is_empty()
        };
        if held {
            return false;
        }
        let Some(screen) = self.screen_view_now() else {
            return false;
        };
        let delta = metrics.drag_delta(previous, self.cursor);
        let modifiers = super::glfw_modifiers(self.modifiers);
        let mut canceled = false;
        self.native_screen_mouse_moved_pre(&screen, delta, modifiers, &mut canceled);
        if !canceled {
            self.native_screen_pointer_motion(&screen, delta, modifiers);
        }
        canceled
    }
    /// Notify `screen_pointer_motion` observers of a drag that passed both
    /// the screen Pre and the container gate.
    pub(super) fn screen_pointer_motion_drag(&self, post: &ScreenMousePost) {
        let ScreenMousePost::Drag { delta, .. } = post else {
            return;
        };
        let Some(screen) = self.screen_view_now() else {
            return;
        };
        self.native_screen_pointer_motion(&screen, *delta, super::glfw_modifiers(self.modifiers));
    }
    pub(super) fn screen_key_released(&self, key: KeyCode) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ScreenKeyReleasedPre) {
            return false;
        }
        let Some(name) = keybinds::key_name(key) else {
            return false;
        };
        let Some(screen) = self.screen_view_now() else {
            return false;
        };
        let mut canceled = false;
        self.native_screen_key_released_pre(
            &screen,
            name,
            super::glfw_modifiers(self.modifiers),
            &mut canceled,
        );
        canceled
    }
}

/// Whether `rgba` is a whole `width` x `height` image that fits a
/// `slot_width` x `slot_height` atlas slot (a native mod's `mod_image`).
fn mod_image_fits(width: u32, height: u32, rgba: usize, slot_width: u32, slot_height: u32) -> bool {
    width > 0
        && height > 0
        && width <= slot_width
        && height <= slot_height
        && rgba == width as usize * height as usize * 4
}

/// Whether F3's debug screen, open when `debug`, covers `corner`
/// (`DebugScreenOverlay.extractRenderState`): its left and right columns
/// the top corners, and its charts the bottom corners `charts` (bottom left,
/// bottom right) says they are drawn in.
fn debug_takes(corner: Corner, debug: bool, charts: [bool; 2]) -> bool {
    debug
        && match corner {
            Corner::TopLeft | Corner::TopRight => true,
            Corner::BottomLeft => charts[0],
            Corner::BottomRight => charts[1],
        }
}

/// A menu of `MOD_MENUS` or a content mod's menu type, by its name.
fn mod_menu(name: &str) -> Option<(&'static str, usize)> {
    MOD_MENUS
        .into_iter()
        .find(|(menu, _)| *menu == name)
        .or_else(|| horizon_client::containers::mod_menu_type(name).map(|m| (m.id, m.slots)))
}

/// Validates a mod block's container against the 256-slot save format and strips
/// out-of-range slot indices or mismatched menus.
fn checked_block_container(block: &str, mut c: ModContainer) -> Option<ModContainer> {
    if c.slots > ModContainer::MAX_SLOTS {
        log::warn!(
            "refusing mod block container for {block} with {} slots, exceeding the {}-slot save-format limit",
            c.slots,
            ModContainer::MAX_SLOTS,
        );
        return None;
    }
    let n = c.slots;
    for list in c.faces.iter_mut().chain([&mut c.inputs, &mut c.outputs]) {
        list.retain(|&s| s < n);
    }
    c.menu = c
        .menu
        .filter(|m| mod_menu(m).is_some_and(|(_, size)| size == n));
    Some(c)
}

/// The container a content mod's block names in `block/<name>.json`; a vanilla
/// block has none.
fn content_container(block: &str) -> Option<ModContainer> {
    let (id, size) = mod_menu(horizon_client::containers::mod_block_menu(block)?)?;
    Some(ModContainer {
        slots: size,
        faces: [const { Vec::new() }; 6],
        inputs: Vec::new(),
        outputs: Vec::new(),
        menu: Some(id.to_owned()),
    })
}

/// `state` with its property `key` set to `value`; none when the block has
/// no such property or value.
pub(super) fn with_property(
    registry: &BlockRegistry,
    state: BlockStateId,
    key: &str,
    value: &str,
) -> Option<BlockStateId> {
    let mut s = registry.state(state)?.clone();
    match s.properties.get(key) {
        Some(v) if v == value => return Some(state),
        Some(_) => {}
        None => return None,
    }
    s.properties.insert(key.into(), value.into());
    registry.resolve(&s).ok()
}

/// Property `key` of `state`; none for an unknown state or a property it
/// doesn't have.
pub(super) fn state_property<'r>(
    registry: &'r BlockRegistry,
    state: BlockStateId,
    key: &str,
) -> Option<&'r str> {
    registry
        .state(state)?
        .properties
        .get(key)
        .map(String::as_str)
}

/// The state a mod's property write changes `state` to; none when the block
/// has no such property or value, or already has it: `LevelChunk.setBlockState`
/// returns null for the same state, so `Level.setBlock` returns false.
fn property_change(
    registry: &BlockRegistry,
    state: BlockStateId,
    key: &str,
    value: &str,
) -> Option<BlockStateId> {
    with_property(registry, state, key, value).filter(|&id| id != state)
}

/// `config/` in the game folder, beside `options.txt`, made when missing.
fn config_dir(game_dir: &Path) -> std::io::Result<PathBuf> {
    let dir = game_dir.join("config");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// `params` with each value that isn't finite as 0, so a mod's mistake can't
/// put a NaN in every pixel of a pack's picture.
fn finite_params(params: [[f32; 4]; 8]) -> [[f32; 4]; 8] {
    params.map(|v| v.map(|x| if x.is_finite() { x } else { 0.0 }))
}
/// Whether `play_local_sound` takes this sound: a sound event's id (`sound_id`, as
/// `native_play_sound` takes), a finite position, a volume and pitch at or above 0, a repeat
/// gap that isn't negative, and a start a minute away at most.
pub(in crate::game) fn local_sound_ok(sound: &SoundPlay, after: u32) -> bool {
    sound_id(&sound.identifier)
        && sound
            .position
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 30_000_000.0)
        && sound.volume.is_finite()
        && sound.volume >= 0.0
        && sound.pitch.is_finite()
        && sound.pitch >= 0.0
        && sound.delay >= 0
        && sound.effects.valid()
        && after <= 1200
}

/// `v` within `lo..=hi`; `lo` when it is not a number.
fn finite(v: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { lo }
}

/// An item entity as `native_item_entities` lists it.
/// Read by mods only.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(super) struct NativeItemEntity {
    /// The entity's ID.
    pub id: u32,
    pub position: [f64; 3],
    pub stack: ItemStack,
    /// Ticks before a player may pick it up (`ItemEntity.pickupDelay`);
    /// hoppers take it whatever this is.
    pub pickup_delay: u32,
}

/// `AABB.intersects`: the boxes overlap, touching faces excluded.
fn box_meets(b: &horizon_core::geometry::Aabb, min: [f64; 3], max: [f64; 3]) -> bool {
    let (lo, hi) = (b.min_position(), b.max_position());
    lo.x < max[0]
        && hi.x > min[0]
        && lo.y < max[1]
        && hi.y > min[1]
        && lo.z < max[2]
        && hi.z > min[2]
}

/// What `mod_screen_open(mod_id)` does over `screen` (`blocked`: an
/// overlay, a loading world, no window or neither title nor player; `owner`'s own screen
/// open): `None` opens it, `Some` answers without changing anything (true:
/// `mod_id`'s is already open).
fn mod_screen_opens(
    screen: Screen,
    blocked: bool,
    owner: Option<&str>,
    mod_id: &str,
) -> Option<bool> {
    if screen == Screen::Mod {
        return Some(owner == Some(mod_id));
    }
    if screen != Screen::Playing || blocked {
        return Some(false);
    }
    None
}

/// The pointer of a mod's own screen: whether its mod asked for it grabbed
/// (`mod_screen_grab_pointer`), and the raw motion the grabbed pointer made
/// since the screen opened (`mod_screen_mouse_motion`).
#[derive(Default)]
pub(in crate::game) struct ModScreenPointer {
    pub(in crate::game) grab: bool,
    motion: [f64; 2],
}

impl ModScreenPointer {
    /// The screen became `screen`: a mod screen opening starts with a free
    /// pointer and no motion, and any other screen ends the grab.
    pub(in crate::game) fn screen_changed(&mut self, screen: Screen) {
        self.grab = false;
        if screen == Screen::Mod {
            self.motion = [0.0; 2];
        }
    }
    /// A grabbed pointer moved by `(x, y)` device units; motion with the
    /// pointer free is the cursor's, not this.
    pub(in crate::game) fn moved(&mut self, x: f64, y: f64) {
        if self.grab {
            self.motion[0] += x;
            self.motion[1] += y;
        }
    }
    pub(in crate::game) fn motion(&self) -> [f64; 2] {
        self.motion
    }
}

/// Whether a window that gets the focus back takes the pointer again: in the
/// world where it held it, and on a mod's screen whose mod still asks for it.
pub(in crate::game) fn refocus_regrabs(held: bool, screen: Screen, mod_grab: bool) -> bool {
    held && (screen == Screen::Playing || (screen == Screen::Mod && mod_grab))
}

/// A play packet's bytes after its VarInt id, as `client_packet_body` and
/// `client_packet_send_body` offer them: its encoding, read back and stripped.
pub(in crate::game) fn body_after_id(encoded: &[u8]) -> Vec<u8> {
    let mut reader = horizon_protocol::buf::Reader::new(encoded);
    let _ = reader.varint();
    reader.rest().to_vec()
}

fn clientbound_packet_types() -> &'static [mod_api::Identifier] {
    use mod_api::Identifier;
    use std::sync::LazyLock;

    static TYPES: LazyLock<Vec<Identifier>> =
        LazyLock::new(|| packet_types(horizon_protocol::ids::play::clientbound::NAMES));
    &TYPES
}

fn client_packet_view(packet: &horizon_protocol::packets::play::Clientbound) -> ClientPacket {
    use horizon_protocol::packets::play::Clientbound;
    let payload = match packet {
        Clientbound::CustomPayload(payload) => Some(payload),
        _ => None,
    };
    packet_view(clientbound_packet_types(), packet.id(), payload)
}

/// `server_packet`'s view of a clientbound play packet already encoded: its type by `id`, and for a
/// custom payload (`payload` is the bytes after the id) its channel and bytes. A custom payload whose
/// channel does not read is shown as a plain packet.
pub(in crate::game) fn clientbound_body_view(id: i32, payload: &[u8]) -> ClientPacket {
    use horizon_protocol::packets::configuration::CustomPayload;

    let custom = (id == horizon_protocol::ids::play::clientbound::CUSTOM_PAYLOAD)
        .then(|| {
            let mut reader = horizon_protocol::buf::Reader::new(payload);
            use horizon_protocol::buf::{Codec, Ident};
            let channel = Ident::read(&mut reader).ok()?;
            Some(CustomPayload {
                channel,
                data: reader.rest().to_vec(),
            })
        })
        .flatten();
    packet_view(clientbound_packet_types(), id, custom.as_ref())
}

/// `client_packet_send`'s view of a packet the game sends, and `serverbound_packet`'s of one a player
/// sent: as `client_packet_view`.
pub(in crate::game) fn serverbound_packet_view(
    packet: &horizon_protocol::packets::play::Serverbound,
) -> ClientPacket {
    use horizon_protocol::packets::play::Serverbound;
    use mod_api::Identifier;
    use std::sync::LazyLock;

    static TYPES: LazyLock<Vec<Identifier>> =
        LazyLock::new(|| packet_types(horizon_protocol::ids::play::serverbound::NAMES));
    let payload = match packet {
        Serverbound::CustomPayload(payload) => Some(payload),
        _ => None,
    };
    packet_view(&TYPES, packet.id(), payload)
}

/// One direction's packet type identifiers, by protocol id.
fn packet_types(names: &[&str]) -> Vec<mod_api::Identifier> {
    names
        .iter()
        .map(|name| mod_api::Identifier::parse(name).expect("protocol packet type identifier"))
        .collect()
}

/// A packet's type or `horizon:unknown` outside the protocol's table.
fn packet_type(types: &[mod_api::Identifier], id: i32) -> &mod_api::Identifier {
    use mod_api::Identifier;
    use std::sync::LazyLock;

    static UNKNOWN: LazyLock<Identifier> =
        LazyLock::new(|| Identifier::parse("horizon:unknown").unwrap());
    usize::try_from(id)
        .ok()
        .and_then(|id| types.get(id))
        .unwrap_or(&UNKNOWN)
}

fn packet_view(
    types: &[mod_api::Identifier],
    id: i32,
    payload: Option<&horizon_protocol::packets::configuration::CustomPayload>,
) -> ClientPacket {
    let id = packet_type(types, id).clone();
    let payload = payload.map(|p| ClientPayload::new(p.channel.clone(), p.data.clone()));
    ClientPacket::new(id, payload)
}

#[cfg(test)]
#[path = "shared/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "shared/item_fall_on_tests.rs"]
mod item_fall_on_tests;

#[cfg(test)]
#[path = "shared/particle_count_tests.rs"]
pub(super) mod particle_count_tests;
