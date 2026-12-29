//! How the engine draws a few things a crate above may change (docs/layers.md, plan M5): PvP &
//! HUD's look today. Every field's default is vanilla's, so with nothing set the game looks and
//! sounds as vanilla does.
//!
//! Plain data, pushed: a crate changes its own fields of the look of the player whose turn it is
//! ([`update`]; splitscreen players each have theirs: [`crate::seat`]) when its settings load or
//! change, and the engine reads it where it draws ([`engine::get`]). Several crates share the
//! look, each keeping to its fields. Nothing is asked of a crate per frame.
use std::sync::Mutex;

/// What the engine reads. Built from `Look::default()`, then its fields set.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// 1.8.9's pictures of a fight: the sword block, the flat item pose and the hand swing.
    pub legacy_pose: bool,
    /// No attack indicator under the crosshair or beside the hotbar.
    pub hide_attack_indicator: bool,
    /// The `entity.player.attack.*` sounds a server sends are left out (1.9 added them with the
    /// attack cooldown; 1.8.9 played none on a hit).
    pub mute_attack_sounds: bool,
    /// The sweep and damage-heart particles a server sends are left out (1.9 added them).
    pub hide_attack_particles: bool,
    /// The block outline, hurt overlay and glint colours the renderer draws with.
    pub frame: Frame,
    /// The first-person shield's size, in percent.
    pub shield_size: u8,
    /// The totem animation's scale.
    pub totem_scale: f32,
    /// How far down the first-person fire overlay moves, as a fraction of its height.
    pub fire_lower: f32,
    /// Lava's fog as with Fire Resistance, without the effect.
    pub clear_lava: bool,
    /// Water's fog as after 30 seconds under water, from the first moment.
    pub clear_water: bool,
    pub chat: Chat,
    /// The status effect icons at the top right are left out (a crate shows the effects itself).
    pub hide_effect_icons: bool,
    /// The time of day this player sees, as `/time set` takes it (0 to 23999); `None` for the
    /// world's. Only what is drawn follows it, never what plays by the world's time.
    pub time_of_day: Option<i64>,
    /// The rain and thunder levels this player sees (0 to 1); `None` for the world's.
    pub weather: Option<(f32, f32)>,
    /// How F3+B's hitboxes are drawn.
    pub hitboxes: Hitboxes,
}
impl Default for Look {
    fn default() -> Self {
        Self {
            legacy_pose: false,
            hide_attack_indicator: false,
            mute_attack_sounds: false,
            hide_attack_particles: false,
            frame: Frame::default(),
            shield_size: 100,
            totem_scale: 1.0,
            fire_lower: 0.0,
            clear_lava: false,
            clear_water: false,
            chat: Chat::default(),
            hide_effect_icons: false,
            time_of_day: None,
            weather: None,
            hitboxes: Hitboxes::default(),
        }
    }
}
impl Look {
    /// Whether the sound `name` a server sent is left out ([`Look::mute_attack_sounds`]).
    pub fn mutes_sound(&self, name: &str) -> bool {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        self.mute_attack_sounds && name.starts_with("entity.player.attack.")
    }
    /// The day time drawn while the world's is `world`: the same day (the moon's phase follows the
    /// world's), at [`Look::time_of_day`].
    pub fn day_time(&self, world: i64) -> i64 {
        match self.time_of_day {
            Some(t) => {
                let day = world.div_euclid(24000);
                // The first and the last day a clock can have don't fit whole: a day of the same
                // moon stands in for them.
                let day = match day {
                    _ if day < i64::MIN / 24000 => day + 8,
                    _ if day >= i64::MAX / 24000 => day - 8,
                    _ => day,
                };
                (day * 24000).saturating_add(t)
            }
            None => world,
        }
    }
}

/// What the renderer reads each frame.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    /// The block outline's colour (`0xAARRGGBB`) and its stroke's scale; `None` for vanilla's.
    pub outline: Option<(u32, f32)>,
    /// The hurt overlay's texel, 0 for vanilla's.
    pub hurt_texel: u32,
    /// The enchantment glint's texel (RGB bytes then 0xFF, `unpack4x8unorm`'s order), 0 for
    /// vanilla's.
    pub glint: u32,
}

/// The style of the hitboxes F3+B shows (`EntityHitboxDebugRenderer`). It holds only what can be
/// left out or recoloured: which entities get a box, its size and what hides it stay vanilla's.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hitboxes {
    /// The red box at a living entity's eye height is left out.
    pub hide_eye_line: bool,
    /// The blue arrow along an entity's view is left out.
    pub hide_look_line: bool,
    /// The box's colour, `0xAARRGGBB`.
    pub colour: u32,
    /// Every line's width in pixels; read it through [`Hitboxes::line_width`].
    pub width: f32,
}
impl Hitboxes {
    /// `GizmoStyle.stroke`'s width, vanilla's.
    pub const VANILLA_WIDTH: f32 = 2.5;
    /// The width to draw with: never over vanilla's. A line is centred on the box's edge, so a
    /// wider one would show past the hitbox, and past a wall's corner, further than vanilla's.
    /// A negative width, which the shader draws as wide as a positive one, gives vanilla's too.
    pub fn line_width(&self) -> f32 {
        if (0.0..=Self::VANILLA_WIDTH).contains(&self.width) {
            self.width
        } else {
            Self::VANILLA_WIDTH
        }
    }
}
impl Default for Hitboxes {
    fn default() -> Self {
        Self {
            hide_eye_line: false,
            hide_look_line: false,
            colour: 0xFFFF_FFFF,
            width: Self::VANILLA_WIDTH,
        }
    }
}

/// The chat's extras. Each is off in vanilla.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chat {
    /// The local time before each message.
    pub timestamps: bool,
    /// A message repeated in a row shows once with its count.
    pub compact: bool,
    /// A click on a message (where it has no click action) copies it.
    pub copy: bool,
    /// Ctrl+F in the chat searches its messages.
    pub search: bool,
}

/// Each seat's look; a seat that never set one has vanilla's.
static LOOKS: Mutex<Vec<Look>> = Mutex::new(Vec::new());

/// Changes the look of the player whose turn it is: `change` sets the fields its crate owns and
/// leaves the others' be. `change` runs without the lock held (on a copy), so it may read the
/// look ([`engine::get`]) or nest another `update`; only the fields it changed are written
/// back, so a change made meanwhile to other fields survives.
pub fn update(change: impl FnOnce(&mut Look)) {
    let seat = crate::seat();
    let before = {
        let mut looks = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
        if looks.len() <= seat {
            looks.resize(seat + 1, Look::default());
        }
        looks[seat]
    };
    let mut next = before;
    change(&mut next);
    let mut looks = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
    if looks.len() <= seat {
        looks.resize(seat + 1, Look::default());
    }
    let cur = &mut looks[seat];
    if next.legacy_pose != before.legacy_pose {
        cur.legacy_pose = next.legacy_pose;
    }
    if next.hide_attack_indicator != before.hide_attack_indicator {
        cur.hide_attack_indicator = next.hide_attack_indicator;
    }
    if next.mute_attack_sounds != before.mute_attack_sounds {
        cur.mute_attack_sounds = next.mute_attack_sounds;
    }
    if next.hide_attack_particles != before.hide_attack_particles {
        cur.hide_attack_particles = next.hide_attack_particles;
    }
    // Committed member by member, so a nested update's change to a sibling member
    // (an outer outline, an inner glint) is not overwritten when the outer returns.
    if next.frame.outline != before.frame.outline {
        cur.frame.outline = next.frame.outline;
    }
    if next.frame.hurt_texel != before.frame.hurt_texel {
        cur.frame.hurt_texel = next.frame.hurt_texel;
    }
    if next.frame.glint != before.frame.glint {
        cur.frame.glint = next.frame.glint;
    }
    if next.shield_size != before.shield_size {
        cur.shield_size = next.shield_size;
    }
    if next.totem_scale != before.totem_scale {
        cur.totem_scale = next.totem_scale;
    }
    if next.fire_lower != before.fire_lower {
        cur.fire_lower = next.fire_lower;
    }
    if next.clear_lava != before.clear_lava {
        cur.clear_lava = next.clear_lava;
    }
    if next.clear_water != before.clear_water {
        cur.clear_water = next.clear_water;
    }
    if next.chat.timestamps != before.chat.timestamps {
        cur.chat.timestamps = next.chat.timestamps;
    }
    if next.chat.compact != before.chat.compact {
        cur.chat.compact = next.chat.compact;
    }
    if next.chat.copy != before.chat.copy {
        cur.chat.copy = next.chat.copy;
    }
    if next.chat.search != before.chat.search {
        cur.chat.search = next.chat.search;
    }
    if next.hide_effect_icons != before.hide_effect_icons {
        cur.hide_effect_icons = next.hide_effect_icons;
    }
    if next.time_of_day != before.time_of_day {
        cur.time_of_day = next.time_of_day;
    }
    if next.weather != before.weather {
        cur.weather = next.weather;
    }
    if next.hitboxes.hide_eye_line != before.hitboxes.hide_eye_line {
        cur.hitboxes.hide_eye_line = next.hitboxes.hide_eye_line;
    }
    if next.hitboxes.hide_look_line != before.hitboxes.hide_look_line {
        cur.hitboxes.hide_look_line = next.hitboxes.hide_look_line;
    }
    if next.hitboxes.colour != before.hitboxes.colour {
        cur.hitboxes.colour = next.hitboxes.colour;
    }
    if next.hitboxes.width != before.hitboxes.width {
        cur.hitboxes.width = next.hitboxes.width;
    }
}

/// The engine's side. Only the engine calls it.
pub mod engine {
    use super::*;

    /// The look of the player whose turn it is: vanilla's until something set one.
    pub fn get() -> Look {
        let looks = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
        looks.get(crate::seat()).copied().unwrap_or_default()
    }

    /// Seat `seat` goes back to vanilla's look, as if nothing had set one: the engine calls it
    /// when that player leaves, so the next player on the seat starts vanilla's.
    pub fn reset(seat: usize) {
        let mut looks = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(look) = looks.get_mut(seat) {
            *look = Look::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_seat_sees_its_own_look_and_vanillas_until_set() {
        // Seats no other test plays, as the looks are shared.
        crate::engine::set_seat(5);
        assert_eq!(engine::get(), Look::default());
        update(|look| look.legacy_pose = true);
        // Another crate's change keeps the first one's.
        update(|look| look.clear_water = true);
        let look = engine::get();
        assert!(look.legacy_pose && look.clear_water);
        crate::engine::set_seat(4);
        assert_eq!(engine::get(), Look::default());
        crate::engine::set_seat(0);
    }

    #[test]
    fn a_change_may_read_and_nest_without_deadlocking() {
        // Seat 6: no other test plays it. Holding the lock across `change` would deadlock
        // both the read and the nested update below.
        crate::engine::set_seat(6);
        update(|look| look.legacy_pose = true);
        update(|look| {
            assert!(engine::get().legacy_pose, "reads the look as it was");
            update(|inner| inner.clear_lava = true);
            look.clear_water = true;
        });
        let look = engine::get();
        assert!(look.legacy_pose && look.clear_lava && look.clear_water);
        // A nested update to a sibling member survives the outer update's commit:
        // the outer changes the outline and timestamps, the inner the glint and search.
        update(|look| {
            look.frame.outline = Some((0xffff_0000, 1.0));
            look.chat.timestamps = true;
            update(|inner| {
                inner.frame.glint = 0x00ff_00ff;
                inner.chat.search = true;
            });
        });
        let look = engine::get();
        assert_eq!(look.frame.outline, Some((0xffff_0000, 1.0)));
        assert_eq!(look.frame.glint, 0x00ff_00ff);
        assert!(look.chat.timestamps && look.chat.search);
        crate::engine::set_seat(0);
    }

    #[test]
    fn a_reset_seat_goes_back_to_vanilla() {
        // Seat 7: no other test plays it.
        crate::engine::set_seat(7);
        update(|look| look.legacy_pose = true);
        assert!(engine::get().legacy_pose);
        engine::reset(7);
        assert_eq!(engine::get(), Look::default());
        // A seat that never had a look resets without a panic.
        engine::reset(99);
        crate::engine::set_seat(0);
    }

    #[test]
    fn attack_sounds_go_only_when_muted() {
        let mut look = Look::default();
        let attacks = [
            "minecraft:entity.player.attack.strong",
            "entity.player.attack.sweep",
            "minecraft:entity.player.attack.nodamage",
        ];
        assert!(!attacks.iter().any(|name| look.mutes_sound(name)));
        look.mute_attack_sounds = true;
        assert!(attacks.iter().all(|name| look.mutes_sound(name)));
        // 1.8.9 had the hurt sound: it stays.
        assert!(!look.mutes_sound("minecraft:entity.player.hurt"));
    }

    #[test]
    fn a_fixed_time_keeps_the_worlds_day() {
        // Day 9 at 5000: the moon's phase (the day number) stays, the time of day is the chosen.
        let world = 9 * 24000 + 5000;
        let mut look = Look::default();
        assert_eq!(look.day_time(world), world);
        look.time_of_day = Some(18000);
        assert_eq!(look.day_time(world), 9 * 24000 + 18000);
        look.time_of_day = Some(6000);
        assert_eq!(look.day_time(-100), -24000 + 6000);
        // The first day that fits whole stays the same day.
        let first = i64::MIN / 24000 * 24000;
        assert_eq!(look.day_time(first), first + 6000);
        // A server can send any clock: it stays at the chosen time, with the same moon.
        for world in [i64::MIN, i64::MIN + 24000, i64::MAX - 24000, i64::MAX] {
            for t in [0, 6000, 23999] {
                look.time_of_day = Some(t);
                let shown = look.day_time(world);
                assert_eq!(shown.rem_euclid(24000), t, "{world}");
                let moon = |time: i64| time.div_euclid(24000).rem_euclid(8);
                assert_eq!(moon(shown), moon(world), "{world}");
            }
        }
    }
}
