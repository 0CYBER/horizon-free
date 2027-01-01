//! Beacons (`BeaconBlockEntity`, `BeaconMenu`, `BeaconScreen`,
//! `BeaconRenderer`): the beam sections tinted by stained glass, the pyramid
//! levels every 80 ticks, the primary/secondary effects for players in
//! range, the activate/ambient/deactivate sounds, the 230x219 menu with its
//! power buttons and payment slot, and the rotating, scrolling beam.
use super::{
    Game,
    stations::{INPUT, Kind},
};
use horizon_client::{
    containers::{Beacon, BlockEntity},
    effects::EffectInstance,
    hud::HudBatch,
    items::ItemStack,
    mesher::Vertex,
    mobs::render::{DYE, DYE_NAMES},
    test_instance_block::Status,
    text::Text,
    widgets::{Narratable, narratable},
};
use horizon_core::position::BlockPos;
use horizon_protocol::packets::play::{self, Serverbound as S};
use horizon_world::registry::BlockStateId;

/// The beacon screen is 54 px wider than the 176-px menus it shares an origin with.
pub(super) const SHIFT: f32 = -27.0;
pub(super) const HEIGHT: f32 = 219.0;
/// `BEACON_EFFECTS` in order, with the pyramid level each needs.
pub(super) const EFFECTS: [(&str, i32); 6] = [
    ("speed", 1),
    ("haste", 1),
    ("resistance", 2),
    ("jump_boost", 2),
    ("strength", 3),
    ("regeneration", 4),
];
/// `BeaconScreen.extractBackground`'s payment row in drawing order, with each
/// item's x: netherite, emerald, diamond, gold, iron. Not by value: the
/// emerald is left of the diamond.
const PAYMENT_ROW: [(&str, f32); 5] = [
    ("minecraft:netherite_ingot", 20.0),
    ("minecraft:emerald", 41.0),
    ("minecraft:diamond", 63.0),
    ("minecraft:gold_ingot", 86.0),
    ("minecraft:iron_ingot", 108.0),
];
/// `BeaconMenu.PaymentSlot` and the player inventory, relative to the 176 origin.
pub(super) fn slot_position(i: usize) -> Option<(f32, f32)> {
    Some(match i {
        0..9 => (36.0 + SHIFT + i as f32 * 18.0, 195.0),
        9..36 => (
            36.0 + SHIFT + ((i - 9) % 9) as f32 * 18.0,
            137.0 + ((i - 9) / 9) as f32 * 18.0,
        ),
        INPUT => (136.0 + SHIFT, 110.0),
        _ => return None,
    })
}
/// A power button: (effect index, x, y, primary) relative to the beacon's left edge.
fn buttons() -> Vec<(usize, f32, f32, bool)> {
    let mut out = Vec::new();
    let tiers: [&[usize]; 3] = [&[0, 1], &[2, 3], &[4]];
    for (tier, effects) in tiers.iter().enumerate() {
        let count = effects.len() as i32;
        let total = count * 22 + (count - 1) * 2;
        for (c, &e) in effects.iter().enumerate() {
            let x = 76 + c as i32 * 24 - total / 2;
            out.push((e, x as f32, 22.0 + tier as f32 * 25.0, true));
        }
    }
    // Tier 4: regeneration, then the upgrade (primary II) button.
    let total = 2 * 22 + 2;
    out.push((5, (167 - total / 2) as f32, 47.0, false));
    out
}
fn upgrade_button() -> (f32, f32) {
    let total = 2 * 22 + 2;
    ((167 + 24 - total / 2) as f32, 47.0)
}
fn inside(p: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> bool {
    p.0 >= x && p.1 >= y && p.0 < x + w && p.1 < y + h
}
/// `BeaconPowerButton.setEffect`'s tooltip: the effect's description, and for
/// `BeaconUpgradePowerButton` (`createEffectDescription`) " II" after it.
fn effect_tooltip(e: usize, upgraded: bool) -> Text {
    let effect = Text::translate(&format!("effect.minecraft.{}", EFFECTS[e].0), &[]);
    if upgraded {
        effect.append(" II")
    } else {
        effect
    }
}
/// `BeaconPowerButton` for the narrator: its effect alone, which its tooltip
/// doesn't repeat (`Tooltip.create(description, null)`).
fn power_button([x, y]: [f32; 2], e: usize, upgraded: bool, active: bool) -> Narratable {
    let effect = effect_tooltip(e, upgraded).plain();
    Narratable::named(effect, [x, y, 22.0, 22.0], active)
        .without_tooltip()
        .order(3)
}
/// `BeaconSpriteScreenButton` for the narrator: its label, and its tooltip,
/// which is the label too.
fn sprite_button([x, y]: [f32; 2], label: &str, active: bool) -> Narratable {
    let label = Text::translate(label, &[]).plain();
    Narratable::button(label.clone(), [x, y, 22.0, 22.0], active)
        .hint(label)
        .order(7)
}
/// `BeaconScreen`: every button's tooltip whichever one the cursor is over
/// (`BeaconPowerButton`'s its effect, `BeaconSpriteScreenButton`'s its label),
/// hovered whether or not it is active.
fn hovered_tooltip(
    local: (f32, f32),
    primary: Option<usize>,
    buttons: &[(usize, f32, f32, bool)],
) -> Option<Text> {
    for &(e, x, y, _) in buttons {
        if inside(local, x, y, 22.0, 22.0) {
            return Some(effect_tooltip(e, false));
        }
    }
    if let Some(p) = primary {
        let (x, y) = upgrade_button();
        if inside(local, x, y, 22.0, 22.0) {
            return Some(effect_tooltip(p, true));
        }
    }
    if inside(local, 164.0, 107.0, 22.0, 22.0) {
        return Some(Text::translate("gui.done", &[]));
    }
    if inside(local, 190.0, 107.0, 22.0, 22.0) {
        return Some(Text::translate("gui.cancel", &[]));
    }
    None
}
fn effect_id(name: &str) -> Option<&'static str> {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    EFFECTS.iter().map(|(e, _)| *e).find(|e| *e == n)
}
/// `ARGB.average`.
fn average(a: u32, b: u32) -> u32 {
    let ch = |c: u32, s: u32| (c >> s) & 255;
    [16, 8, 0]
        .iter()
        .fold(0, |acc, &s| acc | ((ch(a, s) + ch(b, s)) / 2) << s)
}
impl Game<'_> {
    /// `TestInstanceBlockEntity.getBeamSections`: grey while running, green
    /// for a pass, red for a failed required test and orange for an optional
    /// one; each section is one block tall and the last runs to the sky.
    fn test_instance_beam(&self, e: &BlockEntity) -> Option<Vec<(u32, i32)>> {
        let BlockEntity::TestInstanceBlock(b) = e else {
            return None;
        };
        let color = match b.data.status {
            Status::Cleared => return None,
            Status::Running => 0x80_8080,
            Status::Finished if b.data.error_message.is_none() => 0x00_FF00,
            Status::Finished => {
                let required = b
                    .data
                    .test
                    .as_deref()
                    .and_then(|key| self.test_def(key))
                    .is_none_or(|t| t.required);
                if required { 0xFF_0000 } else { 0xFF_8000 }
            }
        };
        Some(vec![(color, 1)])
    }

    /// The beam color of a `BeaconBeamBlock` (stained glass and panes, the beacon).
    fn beam_color(&self, name: &str) -> Option<u32> {
        if name == "minecraft:beacon" {
            return Some(DYE[0]);
        }
        let n = name.strip_prefix("minecraft:")?;
        let dye = n
            .strip_suffix("_stained_glass")
            .or_else(|| n.strip_suffix("_stained_glass_pane"))?;
        DYE_NAMES.iter().position(|d| *d == dye).map(|i| DYE[i])
    }
    /// `IBlockStateExtension.getBeaconColorMultiplier` of `state` (named `name`) at `pos`
    /// for the beacon at `beacon`: the beam colour of a `BeaconBeamBlock`, unless a part of the
    /// state answers. The beam keeps the answer's red, green and blue.
    pub(super) fn beacon_color(
        &self,
        state: BlockStateId,
        name: &str,
        pos: [i32; 3],
        beacon: [i32; 3],
    ) -> Option<u32> {
        let own = self.beam_color(name);
        if !super::api_values::block_state::block_listens(
            mod_api::HookId::BeaconColorMultiplier,
            state,
        ) {
            return own;
        }
        let mut color = own;
        let [x, y, z] = pos;
        let [bx, by, bz] = beacon;
        self.native_beacon_color_multiplier(
            state,
            BlockPos::new(x, y, z),
            BlockPos::new(bx, by, bz),
            &mut color,
        );
        color.map(|c| c & 0xFF_FFFF)
    }
    /// `getHeight(WORLD_SURFACE)`: above the highest non-air block.
    pub(super) fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.world
            .world_surface(x, z, |id| self.res.facts().is_air(id))
    }
    /// `BeaconBlockEntity.tick` of the beacon at `key`.
    pub(super) fn tick_beacon_at(&mut self, key: (i32, i32, i32)) {
        // Only every 80th tick changes the levels, and with them runs the effects,
        // the sounds and the advancement.
        if self.world.game_time % 80 != 0 && self.tick_beacon_in_place(key, false) {
            return;
        }
        let Some((lease, BlockEntity::Beacon(mut b))) = self.world.block_entities.take(&key) else {
            return;
        };
        let previous = b.levels;
        self.tick_beacon(key, &mut b, false);
        let current = b.levels;
        self.world.block_entities.put(lease, BlockEntity::Beacon(b));
        if (previous == 0) != (current == 0) {
            self.native_beacon_state_change(self.dim.id(), [key.0, key.1, key.2], current > 0);
        }
    }
    /// `ClientLevel.tickBlockEntities` for beacons: a server's chunk data
    /// carries no beam sections, so the client builds them too; effects,
    /// sounds and the advancement stay with the server.
    pub(super) fn client_tick_beacons(&mut self) {
        let keys: Vec<_> = self
            .world
            .block_entities
            .listed(horizon_client::block_entities::Listed::Beacon)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            if self.tick_beacon_in_place(key, true) {
                continue;
            }
            let Some((lease, BlockEntity::Beacon(mut b))) = self.world.block_entities.take(&key)
            else {
                continue;
            };
            self.tick_beacon(key, &mut b, true);
            self.world.block_entities.put(lease, BlockEntity::Beacon(b));
        }
    }
    /// Ticks a beacon that stays in the map, its state out of it for the while.
    /// Taking the block entity out and putting it back costs several times the
    /// tick itself with thousands of beacons. For ticks that run nothing which
    /// could replace the block entity. False, with nothing done, when a mod
    /// listens to the colour hook: it must read no block entity here while the
    /// beacon ticks.
    fn tick_beacon_in_place(&mut self, key: (i32, i32, i32), client: bool) -> bool {
        if mod_api::__private::has_scoped_hook(mod_api::HookId::BeaconColorMultiplier) {
            return false;
        }
        let Some(BlockEntity::Beacon(slot)) = self.world.block_entities.get_mut(&key) else {
            return true;
        };
        let mut b = std::mem::take(&mut **slot);
        self.tick_beacon(key, &mut b, client);
        if let Some(BlockEntity::Beacon(slot)) = self.world.block_entities.get_mut(&key) {
            **slot = b;
        }
        true
    }
    fn tick_beacon(&mut self, (x, y, z): (i32, i32, i32), b: &mut Beacon, client: bool) {
        let mut check = if b.last_check_y < y {
            b.checking.clear();
            b.last_check_y = y - 1;
            y
        } else {
            b.last_check_y + 1
        };
        let surface = self.world_surface(x, z);
        let mut i = 0;
        while i < 10 && check <= surface {
            let state = self.world.block(x, check, z);
            let f = self.res.facts().get(state);
            if let Some(color) = self.beacon_color(state, &f.name, [x, check, z], [x, y, z]) {
                if b.checking.len() <= 1 {
                    b.checking.push((color, 1));
                } else if let Some(last) = b.checking.last_mut() {
                    if color == last.0 {
                        last.1 += 1;
                    } else {
                        let mixed = average(last.0, color);
                        b.checking.push((mixed, 1));
                    }
                }
            } else {
                let Some(last) = b
                    .checking
                    .last_mut()
                    .filter(|_| f.dampening < 15 || &*f.name == "minecraft:bedrock")
                else {
                    b.checking.clear();
                    b.last_check_y = surface;
                    break;
                };
                last.1 += 1;
            }
            check += 1;
            b.last_check_y += 1;
            i += 1;
        }
        let previous = b.levels;
        if self.world.game_time % 80 == 0 {
            if !b.sections.is_empty() {
                b.levels = self.beacon_base(x, y, z);
            }
            if !client && b.levels > 0 && !b.sections.is_empty() {
                self.beacon_effects([x, y, z], b);
                self.beacon_sound([x, y, z], "minecraft:block.beacon.ambient");
            }
        }
        if b.last_check_y >= surface {
            b.last_check_y = self.world.bottom_y() - 1;
            b.sections = std::mem::take(&mut b.checking);
            let (was, is) = (previous > 0, b.levels > 0);
            if !was && is {
                if !client {
                    self.beacon_sound([x, y, z], "minecraft:block.beacon.activate");
                    let levels = b.levels;
                    self.for_each_player(|g| g.beacon_constructed([x, y, z], levels));
                }
            } else if was && !is && !client {
                self.beacon_sound([x, y, z], "minecraft:block.beacon.deactivate");
            }
        }
    }
    /// `BeaconBlockEntity.tick` after activating: `CONSTRUCT_BEACON` for a
    /// player in the box `AABB(x, y, z, x, y - 4, z).inflate(10, 5, 10)`.
    fn beacon_constructed(&mut self, p: [i32; 3], levels: i32) {
        let Some(bb) = self
            .player
            .as_ref()
            .map(|pl| pl.dimensions.bounds(pl.position))
        else {
            return;
        };
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let [x, y, z] = p.map(f64::from);
        if lo.x < x + 10.0
            && hi.x > x - 10.0
            && lo.y < y + 5.0
            && hi.y > y - 9.0
            && lo.z < z + 10.0
            && hi.z > z - 10.0
        {
            self.trigger_construct_beacon(levels);
        }
    }
    pub(super) fn beacon_sound(&mut self, p: [i32; 3], sound: &str) {
        let at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + 0.5,
            f64::from(p[2]) + 0.5,
        ];
        self.audio.play(sound, Some(at), 1.0, 1.0);
    }
    /// `updateBase`: complete layers of `beacon_base_blocks` below.
    fn beacon_base(&self, x: i32, y: i32, z: i32) -> i32 {
        let base = self
            .res
            .items()
            .block_tags
            .get("minecraft:beacon_base_blocks");
        let mut levels = 0;
        for step in 1..=4 {
            let ly = y - step;
            if ly < self.world.bottom_y() {
                break;
            }
            let ok = (x - step..=x + step).all(|lx| {
                (z - step..=z + step).all(|lz| {
                    let name = &self.res.facts().get(self.world.block(lx, ly, lz)).name;
                    base.is_some_and(|t| t.contains(&**name))
                })
            });
            if !ok {
                break;
            }
            levels = step;
        }
        levels
    }
    /// `applyEffects`: the powers for players within `levels * 10 + 10` (any height above).
    /// `BeaconBlockEntity.applyEffects`: every player in range.
    fn beacon_effects(&mut self, p: [i32; 3], b: &Beacon) {
        self.for_each_player(|g| g.beacon_effects_on_player(p, b));
    }
    fn beacon_effects_on_player(&mut self, p: [i32; 3], b: &Beacon) {
        let Some(primary) = b.primary.as_deref().and_then(effect_id) else {
            return;
        };
        let range = f64::from(b.levels * 10 + 10);
        let Some((pp, pl)) = self.player.as_ref().map(|p| (p.position, p.dimensions)) else {
            return;
        };
        let height = f64::from(self.world.top_y() - self.world.bottom_y());
        let bounds = pl.bounds(pp);
        if !effect_box_hits(
            p,
            range,
            height,
            [
                bounds.min_position().x,
                bounds.min_position().y,
                bounds.min_position().z,
            ],
            [
                bounds.max_position().x,
                bounds.max_position().y,
                bounds.max_position().z,
            ],
        ) {
            return;
        }
        let secondary = b.secondary.as_deref().and_then(effect_id);
        let amplifier = i32::from(b.levels >= 4 && secondary == Some(primary));
        let duration = (9 + b.levels * 2) * 20;
        let ambient = |id, amp| EffectInstance {
            ambient: true,
            ..EffectInstance::new(id, duration, amp)
        };
        self.potions.effects.add(ambient(primary, amplifier));
        if let Some(s) = secondary.filter(|&s| b.levels >= 4 && s != primary) {
            self.potions.effects.add(ambient(s, 0));
        }
    }
    /// Opening the menu shows the beacon's current powers.
    pub(super) fn beacon_opened(&mut self) {
        let Some(s) = self.station.as_ref().filter(|s| s.kind == Kind::Beacon) else {
            return;
        };
        let pos = s.pos;
        let (p, sec) = match self.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
            Some(BlockEntity::Beacon(b)) => (b.primary.clone(), b.secondary.clone()),
            _ => (None, None),
        };
        let index =
            |e: Option<String>| e.and_then(|e| EFFECTS.iter().position(|(n, _)| e.ends_with(n)));
        if let Some(s) = self.station.as_mut() {
            s.beacon = [index(p), index(sec)];
        }
    }
    fn beacon_levels(&self) -> i32 {
        let Some(s) = self.station.as_ref() else {
            return 0;
        };
        if let Some(levels) = s.beacon_levels {
            return levels;
        }
        let pos = s.pos;
        match self.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
            Some(BlockEntity::Beacon(b)) => b.levels,
            _ => 0,
        }
    }
    /// Clicks on the power, confirm and cancel buttons.
    /// The effect, upgrade, confirm and cancel buttons a controller can
    /// focus (GUI origin relative).
    pub(super) fn beacon_targets(&self) -> Vec<[f32; 4]> {
        let (ux, uy) = upgrade_button();
        buttons()
            .into_iter()
            .map(|(_, x, y, _)| (x, y))
            .chain([(ux, uy), (164.0, 107.0), (190.0, 107.0)])
            .map(|(x, y)| [x + SHIFT, y, 22.0, 22.0])
            .collect()
    }
    pub(super) fn beacon_click(&mut self, local: (f32, f32)) -> bool {
        let l = (local.0 - SHIFT, local.1);
        let levels = self.beacon_levels();
        let Some(sel) = self.station.as_ref().map(|s| s.beacon) else {
            return false;
        };
        for (e, x, y, primary) in buttons() {
            if !inside(l, x, y, 22.0, 22.0) {
                continue;
            }
            let tier = EFFECTS[e].1;
            let selected = if primary {
                sel[0] == Some(e)
            } else {
                sel[1] == Some(e)
            };
            if tier <= levels.min(if primary { 3 } else { 4 })
                && !selected
                && (primary || levels >= 4)
            {
                if let Some(s) = self.station.as_mut() {
                    if primary {
                        s.beacon[0] = Some(e);
                        if s.beacon[1] != Some(e) {
                            s.beacon[1] = None;
                        }
                    } else {
                        s.beacon[1] = Some(e);
                    }
                }
                self.audio
                    .play("minecraft:ui.button.click", None, 0.25, 1.0);
            }
            return true;
        }
        let (ux, uy) = upgrade_button();
        if inside(l, ux, uy, 22.0, 22.0) {
            if levels >= 4
                && let Some(p) = sel[0]
                && sel[1] != Some(p)
                && let Some(s) = self.station.as_mut()
            {
                s.beacon[1] = Some(p);
                self.audio
                    .play("minecraft:ui.button.click", None, 0.25, 1.0);
            }
            return true;
        }
        if inside(l, 164.0, 107.0, 22.0, 22.0) {
            let paid = self.station.as_ref().is_some_and(|s| s.inputs[0].is_some());
            if paid && sel[0].is_some() {
                self.audio
                    .play("minecraft:ui.button.click", None, 0.25, 1.0);
                self.confirm_beacon(sel);
                self.close_beacon_screen();
            }
            return true;
        }
        if inside(l, 190.0, 107.0, 22.0, 22.0) {
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            self.close_beacon_screen();
            return true;
        }
        false
    }
    fn close_beacon_screen(&mut self) {
        self.close_container();
        self.set_screen(super::Screen::Playing);
        self.capture(true);
    }
    /// `BeaconMenu.updateEffects`: spend the payment and set the powers. On
    /// a server, `BeaconScreen`'s confirm button sends them
    /// (`ServerboundSetBeaconPacket`) and the server's menu does it.
    fn confirm_beacon(&mut self, sel: [Option<usize>; 2]) {
        if self.remote.is_some() {
            let id = |e: Option<usize>| e.and_then(|e| self.remote_effect_network_id(EFFECTS[e].0));
            let (primary, secondary) = (id(sel[0]), id(sel[1]));
            self.send(S::SetBeacon(play::SetBeacon { primary, secondary }));
            return;
        }
        let Some(s) = self.station.as_mut() else {
            return;
        };
        let pos = s.pos;
        s.inputs[0] = None;
        let name = |e: Option<usize>| e.map(|e| format!("minecraft:{}", EFFECTS[e].0));
        let mut select_sound = false;
        if let Some(BlockEntity::Beacon(b)) =
            self.world.block_entities.get_mut(&(pos[0], pos[1], pos[2]))
        {
            b.primary = name(sel[0]);
            b.secondary = name(sel[1]);
            select_sound = !b.sections.is_empty();
        }
        if select_sound {
            self.beacon_sound(pos, "minecraft:block.beacon.power_select");
        }
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
    }
    /// `BeaconScreen`: background, labels, payment icons, power buttons.
    pub(super) fn draw_beacon(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        let (ox, oy) = self.inventory_origin(batch);
        let (bx, by) = (ox + SHIFT, oy);
        let local = (cursor.0 - bx, cursor.1 - by);
        let levels = self.beacon_levels();
        let sel = self.station.as_ref().map_or([None; 2], |s| s.beacon);
        let paid = self.station.as_ref().is_some_and(|s| s.inputs[0].is_some());
        // BeaconScreen draws no title, but has the menu's.
        super::screen_info::name_container(|| {
            self.remote_menu_title().map_or_else(
                || self.translate_with_fallback("container.beacon", "Beacon"),
                |t| t.plain(),
            )
        });
        self.render_transparent_background("beacon", batch);
        let atlas = &self.gui.atlas;
        // `BeaconScreen.extractBackground`.
        batch.texture_blit_baked(
            atlas,
            "gui/container/beacon",
            [bx, by, 230.0, HEIGHT],
            [0.0; 2],
            [256.0; 2],
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let label = 0xFFE0_E0E0;
        for (key, fallback, cx) in [
            ("block.minecraft.beacon.primary", "Primary Power", 62.0),
            ("block.minecraft.beacon.secondary", "Secondary Power", 169.0),
        ] {
            let text = self.translate_with_fallback(key, fallback);
            let atlas = &self.gui.atlas;
            let w = HudBatch::text_width(atlas, &text);
            batch.text(
                atlas,
                &text,
                bx + cx - (w / 2.0).floor(),
                by + 10.0,
                label,
                false,
            );
        }
        for (item, x) in PAYMENT_ROW {
            self.draw_item(batch, &ItemStack::new(item, 1), bx + x, by + 109.0);
        }
        let atlas = &self.gui.atlas;
        let buttons = buttons();
        let tooltip = hovered_tooltip(local, sel[0], &buttons);
        let button =
            |batch: &mut HudBatch, x: f32, y: f32, active: bool, selected: bool, icon: &str| {
                let hover = inside(local, x, y, 22.0, 22.0);
                let sprite = if !active {
                    "button_disabled"
                } else if selected {
                    "button_selected"
                } else if hover {
                    "button_highlighted"
                } else {
                    "button"
                };
                batch.sprite(
                    atlas,
                    &format!("gui/sprites/container/beacon/{sprite}"),
                    bx + x,
                    by + y,
                );
                batch.sprite_scaled(
                    atlas,
                    icon,
                    bx + x + 2.0,
                    by + y + 2.0,
                    18.0,
                    18.0,
                    u32::MAX,
                );
            };
        for (e, x, y, primary) in buttons {
            let tier = EFFECTS[e].1;
            let active = if primary {
                tier <= levels && tier < 4
            } else {
                levels >= 4
            };
            let selected = if primary {
                sel[0] == Some(e)
            } else {
                sel[1] == Some(e)
            };
            let icon = format!("mob_effect/{}", EFFECTS[e].0);
            button(batch, x, y, active, selected, &icon);
            narratable(|| power_button([bx + x, by + y], e, false, active));
        }
        if let Some(p) = sel[0] {
            let (x, y) = upgrade_button();
            let icon = format!("mob_effect/{}", EFFECTS[p].0);
            button(batch, x, y, levels >= 4, sel[1] == Some(p), &icon);
            narratable(|| power_button([bx + x, by + y], p, true, levels >= 4));
        }
        button(
            batch,
            164.0,
            107.0,
            paid && sel[0].is_some(),
            false,
            "gui/sprites/container/beacon/confirm",
        );
        narratable(|| {
            let active = paid && sel[0].is_some();
            sprite_button([bx + 164.0, by + 107.0], "gui.done", active)
        });
        button(
            batch,
            190.0,
            107.0,
            true,
            false,
            "gui/sprites/container/beacon/cancel",
        );
        narratable(|| sprite_button([bx + 190.0, by + 107.0], "gui.cancel", true));
        let slots: Vec<usize> = (0..36)
            .chain([INPUT])
            .filter(|&i| !self.screen_slot_hidden(i))
            .collect();
        self.draw_hovered_slot_highlight(batch, false, ox, oy);
        for i in slots {
            let (sx, sy) = self.slot_position(i);
            horizon_client::widgets::target_as(
                [ox + sx, oy + sy, 16.0, 16.0],
                horizon_client::widgets::Kind::Slot,
            );
            if let Some(stack) = self.slot_mut(i).clone() {
                self.draw_item(batch, &stack, ox + sx, oy + sy);
            }
        }
        self.draw_hovered_slot_highlight(batch, true, ox, oy);
        let mut stack_tip = None;
        if let Some(slot) = self.slot_at(batch, cursor.0, cursor.1) {
            stack_tip = self.slot_mut(slot).clone();
        }
        let browser_tip = self.draw_mod_browser(batch);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        if self.carried.is_some() {
            self.draw_carried(batch);
            if let Some(stack) = stack_tip.filter(|s| self.tooltip_with_carried(s)) {
                self.draw_stack_tooltip(batch, &stack, cursor.0, cursor.1);
            }
        } else if let Some(stack) = stack_tip {
            self.draw_stack_tooltip(batch, &stack, cursor.0, cursor.1);
        } else if let Some(text) = tooltip {
            self.draw_tooltip_lines(batch, &[(text, u32::MAX)], cursor.0, cursor.1);
        }
        if let Some(tooltip) = browser_tip {
            self.draw_mod_browser_tooltip(batch, tooltip);
        }
    }
    /// `BeaconRenderer`: each section's rotating solid beam and its glow. `frustum` is the
    /// camera's, widened by the frame's jitter.
    pub(super) fn beacon_geometry(
        &mut self,
        camera: glam::DVec3,
        alpha: f64,
        frustum: Option<horizon_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
    ) {
        let Some(s) = self
            .gui
            .atlas
            .sprites
            .get("entity/beacon/beacon_beam")
            .copied()
        else {
            return;
        };
        let time = (self.world.game_time.rem_euclid(40)) as f32 + alpha as f32;
        let scoping = self.scoping();
        // `BeaconRenderer.shouldRender` culls at the render distance; far
        // terrain extends that to its own distance.
        let view = f64::from(self.terrain_distance() * 16);
        let world = &self.world;
        // What the camera cannot see is not built. A shader pack may move vertices or draw
        // from another view (its shadow pass), so it gets every beam.
        let frustum =
            frustum.filter(|_| self.pack_ids.is_none() && self.native_shaders.picked.is_empty());
        // A far beam already kept below may outlive its owner. Only a
        // live column may contribute fresh beams to either pass.
        let live = |x: i32, z: i32| self.remote.is_none() || self.streaming.is_lit(x >> 4, z >> 4);
        let mut test_beams: Vec<_> = world
            .block_entities
            .boxes()
            .filter(|(k, _)| live(k.0, k.2))
            .filter_map(|(k, e)| Some((*k, self.test_instance_beam(e)?)))
            .collect();
        let mut beacons = world
            .block_entities
            .listed(horizon_client::block_entities::Listed::Beacon)
            .filter(|(k, _)| live(k.0, k.2))
            .filter_map(|(k, e)| Some((k, beam(e)?)));
        if self.lod.is_none() {
            self.far_beacons.clear();
        } else {
            // The beam stays after its chunk unloads; once the chunk is back,
            // its block entity decides whether the beam is still there.
            self.far_beacons.retain(|&pos, _| {
                let (x, _, z) = pos;
                !live(x, z)
                    || !world.chunks.contains_key(&(x >> 4, z >> 4))
                    || world
                        .block_entities
                        .get(&pos)
                        .is_some_and(|e| beam(e).is_some() || is_test_instance_beam(e))
            });
            for (k, sections) in beacons.by_ref() {
                match self.far_beacons.get_mut(k) {
                    Some(kept) if kept.as_slice() == sections => {}
                    Some(kept) => {
                        kept.clear();
                        kept.extend_from_slice(sections);
                    }
                    None => {
                        self.far_beacons.insert(*k, sections.to_vec());
                    }
                }
            }
            self.far_beacons.extend(test_beams.drain(..));
        }
        let draws = self.world_block_draws(camera, alpha as f32, &[]);
        // With OIT the glow belongs to a separate pass. Otherwise both parts are ordinary
        // entity quads and can share one draw at the same point in the stream.
        let mut instanced = !self.settings.improved_transparency && self.instances_blocks();
        let mut draw = |k: &(i32, i32, i32), sections: &[(u32, i32)]| {
            let base = glam::DVec3::new(f64::from(k.0) + 0.5, f64::from(k.1), f64::from(k.2) + 0.5);
            let offset = base - camera;
            let horizontal = glam::DVec2::new(offset.x, offset.z).length();
            if horizontal >= view {
                return;
            }
            let distance = horizontal as f32;
            let scale = if scoping {
                1.0
            } else {
                (distance / 96.0).max(1.0)
            };
            let origin = (glam::DVec3::new(f64::from(k.0), f64::from(k.1), f64::from(k.2))
                - camera)
                .as_vec3();
            if let Some(frustum) = &frustum {
                let (min, max) = beam_bounds(origin, sections, scale);
                if !frustum.intersects(min, max) {
                    return;
                }
            }
            let mut stock = |out: &mut Vec<Vertex>| {
                let start = out.len();
                // Keep the flags and earlier beams if this beam needs a larger
                // instance buffer than the device can provide.
                if instanced {
                    instanced = self.renderer.as_ref().is_some_and(|r| {
                        r.reserve_block_instances(
                            &mut self.block_instances.borrow_mut(),
                            sections.len(),
                        )
                    });
                }
                if instanced
                    && self.block_instances.borrow_mut().beacon(
                        &mut self.prepared_model_draws.borrow_mut(),
                        start as u32,
                        origin,
                        sections,
                        time,
                        scale,
                        s,
                    )
                {
                    return;
                }
                horizon_client::block_entity_render::beacon_beam(
                    origin, sections, time, scale, s, out,
                );
                // HDR output: the beam shines (entity.wgsl hdr_entity_mark).
                for v in &mut out[start..] {
                    v.layer |= u32::from(horizon_client::mesher::BRIGHT) << 16;
                }
            };
            // Far terrain may retain a beam after its owner unloads. A test
            // instance's diagnostic beam is not a beacon renderer either.
            if let Some(draws) = &draws
                && live(k.0, k.2)
                && world.block_entities.get(k).and_then(beam).is_some()
            {
                draws.draw([k.0, k.1, k.2], world.block(k.0, k.1, k.2), out, stock);
            } else {
                stock(out);
            }
        };
        if self.lod.is_none() {
            // Every beam's chunk is loaded: nothing to keep between frames.
            for (k, sections) in beacons {
                draw(k, sections);
            }
            for (k, sections) in test_beams {
                draw(&k, &sections);
            }
            return;
        }
        for (k, sections) in &self.far_beacons {
            draw(k, sections);
        }
    }
}
/// The camera-relative box round what `beacon_beam` draws at `origin`, with a
/// block of margin: the glow's radius (the turning core stays inside it) and the
/// sections' height, the last one 2048.
fn beam_bounds(
    origin: glam::Vec3,
    sections: &[(u32, i32)],
    scale: f32,
) -> (glam::Vec3, glam::Vec3) {
    let below: i32 = sections
        .split_last()
        .map_or(0, |(_, rest)| rest.iter().map(|s| s.1).sum());
    let reach = 0.25 * scale + 1.0;
    let center = origin + glam::Vec3::new(0.5, 0.0, 0.5);
    (
        center - glam::Vec3::new(reach, 1.0, reach),
        center + glam::Vec3::new(reach, (below + 2048) as f32 + 1.0, reach),
    )
}
/// Whether a test instance block shows a beam (`getBeamSections` not empty).
fn is_test_instance_beam(e: &BlockEntity) -> bool {
    matches!(e, BlockEntity::TestInstanceBlock(b) if b.data.status != Status::Cleared)
}
/// The beam sections of an active beacon (`BeaconRenderer` draws no beam for
/// a beacon without a pyramid or with all sections cleared).
fn beam(e: &BlockEntity) -> Option<&[(u32, i32)]> {
    match e {
        BlockEntity::Beacon(b) if b.levels > 0 && !b.sections.is_empty() => Some(&b.sections),
        _ => None,
    }
}
/// `BeaconBlockEntity.applyEffects` box: `AABB(pos).inflate(range).expandTowards(0, height, 0)`,
/// tested with `AABB.intersects` (strict) against the player's bounding box.
fn effect_box_hits(p: [i32; 3], range: f64, height: f64, lo: [f64; 3], hi: [f64; 3]) -> bool {
    let [x, y, z] = p.map(f64::from);
    lo[0] < x + 1.0 + range
        && hi[0] > x - range
        && lo[1] < y + 1.0 + range + height
        && hi[1] > y - range
        && lo[2] < z + 1.0 + range
        && hi[2] > z - range
}
#[cfg(test)]
mod tests {
    use super::*;
    /// `BeaconScreen.extractBackground`: netherite 20, emerald 41, diamond
    /// 41+22, gold 42+44, iron 42+66.
    #[test]
    fn the_payment_row_reads_netherite_emerald_diamond_gold_iron() {
        assert_eq!(
            PAYMENT_ROW,
            [
                ("minecraft:netherite_ingot", 20.0),
                ("minecraft:emerald", 41.0),
                ("minecraft:diamond", 63.0),
                ("minecraft:gold_ingot", 86.0),
                ("minecraft:iron_ingot", 108.0),
            ]
        );
    }
    /// `BeaconUpgradePowerButton.createEffectDescription` appends " II"; the
    /// primary buttons' description is the bare effect.
    #[test]
    fn only_the_upgrade_button_names_the_second_level() {
        for e in 0..EFFECTS.len() {
            let primary = effect_tooltip(e, false).plain();
            let upgrade = effect_tooltip(e, true).plain();
            assert!(!primary.is_empty());
            assert!(!primary.ends_with(" II"));
            assert_eq!(upgrade, format!("{primary} II"));
        }
    }
    /// `BeaconScreenButton.setTooltip`: every button has one while hovered,
    /// and the sprite buttons' is their label whether or not they are active
    /// (the tick is disabled without a payment and a chosen power).
    #[test]
    fn every_hovered_beacon_button_shows_its_tooltip() {
        let at = |(x, y): (f32, f32)| (x + 11.0, y + 11.0);
        let name =
            |e: usize| horizon_client::lang::get(&format!("effect.minecraft.{}", EFFECTS[e].0));
        let buttons = buttons();
        for &(e, x, y, _) in &buttons {
            let tip = hovered_tooltip(at((x, y)), None, &buttons).unwrap_or_default();
            assert_eq!(tip.plain(), name(e), "button {e}");
        }
        let upgrade = at(upgrade_button());
        assert!(hovered_tooltip(upgrade, None, &buttons).is_none());
        assert_eq!(
            hovered_tooltip(upgrade, Some(0), &buttons).unwrap().plain(),
            format!("{} II", name(0))
        );
        assert_eq!(
            hovered_tooltip(at((164.0, 107.0)), None, &buttons)
                .unwrap_or_default()
                .plain(),
            horizon_client::lang::get("gui.done")
        );
        assert_eq!(
            hovered_tooltip(at((190.0, 107.0)), Some(0), &buttons)
                .unwrap_or_default()
                .plain(),
            horizon_client::lang::get("gui.cancel")
        );
        assert!(hovered_tooltip((0.0, 0.0), Some(0), &buttons).is_none());
    }
    /// `createNarrationMessage`: a power is said by its name alone, and the
    /// sprite buttons as buttons, with their label as the hint.
    #[test]
    fn beacon_buttons_are_narrated() {
        use horizon_client::{lang::get, widgets::What};
        let upgrade = power_button([0.0; 2], 0, true, false);
        let title = format!("{} II", get("effect.minecraft.speed"));
        let active = false;
        assert_eq!(upgrade.what, What::Named { title, active });
        assert_eq!(upgrade.hint.as_deref(), Some(""));
        let confirm = sprite_button([0.0; 2], "gui.done", true);
        let (message, active) = (get("gui.done"), true);
        assert_eq!(confirm.hint.as_ref(), Some(&message));
        assert_eq!(confirm.what, What::Button { message, active });
    }
    #[test]
    fn only_active_beacons_have_beams() {
        let mut b = Beacon::default();
        assert!(beam(&BlockEntity::Beacon(Box::new(b.clone()))).is_none());
        b.levels = 1;
        b.sections.push((0xFFFFFF, 10));
        assert_eq!(
            beam(&BlockEntity::Beacon(Box::new(b))),
            Some(&[(0xFFFFFF, 10)][..])
        );
    }
    /// A beacon ticked where it lies walks its beam and counts its pyramid as
    /// one taken out of the map does, on the 80th tick and between.
    #[test]
    #[ignore = "daily"]
    fn a_beacon_builds_its_beam_and_levels_on_both_sides() {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let registry = &game.pack.assets.registry;
        let state = |name: &str| registry.default_state(name).unwrap();
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        chunk.lit = true;
        game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
        for x in 3..=5 {
            for z in 3..=5 {
                game.world
                    .set(x, 63, z, state("minecraft:iron_block"))
                    .unwrap();
            }
        }
        game.world.set(4, 64, 4, state("minecraft:beacon")).unwrap();
        game.world
            .set(4, 66, 4, state("minecraft:red_stained_glass"))
            .unwrap();
        game.world
            .block_entities
            .insert((4, 64, 4), BlockEntity::Beacon(Box::default()));
        for client in [false, true] {
            game.world
                .block_entities
                .insert((4, 64, 4), BlockEntity::Beacon(Box::default()));
            for _ in 0..200 {
                game.world.game_time += 1;
                if client {
                    game.client_tick_beacons();
                } else {
                    game.tick_beacon_at((4, 64, 4));
                }
            }
            let Some(BlockEntity::Beacon(b)) = game.world.block_entities.get(&(4, 64, 4)) else {
                panic!("the beacon left the map");
            };
            assert_eq!(b.levels, 1, "client {client}");
            assert_eq!(
                b.sections,
                vec![(DYE[0], 2), (DYE[14], 2)],
                "client {client}"
            );
        }
    }
    /// The frustum test must never drop a beam that has a vertex in view: its box
    /// holds every vertex, the far radius and each section included.
    #[test]
    fn beam_bounds_hold_every_vertex() {
        let sprite = horizon_client::hud::Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1,
            h: 1,
        };
        let origin = glam::Vec3::new(-300.0, -5.0, 40.0);
        let sections = [(0xFF0000, 7), (0x00FF00, 90), (0x0000FF, 1)];
        for scale in [1.0, 5.5] {
            let (min, max) = beam_bounds(origin, &sections, scale);
            for time in [0.0, 13.7, 39.9] {
                let mut out = Vec::new();
                horizon_client::block_entity_render::beacon_beam(
                    origin, &sections, time, scale, sprite, &mut out,
                );
                assert!(!out.is_empty());
                for v in out {
                    let p = glam::Vec3::from(v.pos);
                    assert!(p.cmpge(min).all() && p.cmple(max).all(), "{p} {min} {max}");
                }
            }
        }
    }
    #[test]
    fn effect_box_uses_player_overlap() {
        let hit = |x: f64, y: f64| {
            effect_box_hits(
                [0, 100, 0],
                50.0,
                384.0,
                [x - 0.3, y, -0.3],
                [x + 0.3, y + 1.8, 0.3],
            )
        };
        assert!(hit(-50.2, 100.0));
        assert!(!hit(-50.4, 100.0));
        assert!(hit(51.2, 100.0));
        assert!(!hit(51.4, 100.0));
        assert!(hit(0.0, 48.3));
        assert!(!hit(0.0, 48.1));
        assert!(hit(0.0, 534.9));
        assert!(!hit(0.0, 535.0));
    }
}
