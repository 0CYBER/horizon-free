//! `BossHealthOverlay` and `LerpingBossEvent`: the boss bars a client is
//! showing, in the order their add packets arrived.
use crate::{
    hud_overlays::BossBar,
    scoreboard::{comp_text, tag_to_json},
    text::Text,
};
use horizon_protocol::packets::play::{BossAction, BossEvent};

/// `LerpingBossEvent.LERP_MILLISECONDS`.
const LERP_MS: u128 = 100;

/// `Util.getMillis`.
pub fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// One `LerpingBossEvent`.
#[derive(Clone, Debug)]
struct Event {
    id: u128,
    name: Text,
    /// The progress the lerp started from (`progress`).
    progress: f32,
    /// `targetPercent`.
    target: f32,
    /// `setTime`.
    set_at: u128,
    color: u8,
    overlay: u8,
    darken: bool,
    music: bool,
    fog: bool,
}
impl Event {
    /// `LerpingBossEvent.getProgress`.
    fn displayed(&self, now: u128) -> f32 {
        let t = ((now.saturating_sub(self.set_at)) as f32 / LERP_MS as f32).clamp(0.0, 1.0);
        self.progress + (self.target - self.progress) * t
    }
    /// `LerpingBossEvent.setProgress`: the bar starts the next lerp from
    /// whatever it is showing now.
    fn set_progress(&mut self, progress: f32, now: u128) {
        self.progress = self.displayed(now);
        self.target = progress;
        self.set_at = now;
    }
}

/// Snapshot of a displayed bar before conversion to the mod API.
pub struct ModBar {
    pub uuid: u128,
    pub name: Text,
    pub progress: f32,
    pub color: mod_api::BossBarColor,
    pub overlay: mod_api::BossBarOverlay,
    pub darken_screen: bool,
    pub play_boss_music: bool,
    pub create_world_fog: bool,
}

/// `BossHealthOverlay`: the events, plus `GameRenderer`'s world darkening.
#[derive(Clone, Debug, Default)]
pub struct BossOverlay {
    events: Vec<Event>,
    /// `bossOverlayWorldDarkening` and the previous tick's value.
    darken: f32,
    darken_o: f32,
}
impl BossOverlay {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    /// `ClientboundBossEventPacket.dispatch` into `BossHealthOverlay`'s
    /// handler. An id already shown keeps its place when added again.
    pub fn apply(&mut self, packet: &BossEvent, now: u128) {
        // An ordinal past the enum shows as its last value.
        let color = |c: i32| c.clamp(0, 6) as u8;
        let overlay = |o: i32| o.clamp(0, 4) as u8;
        let id = packet.id;
        if let BossAction::Add {
            name,
            progress,
            color: c,
            overlay: o,
            darken,
            music,
            fog,
        } = &packet.action
        {
            let event = Event {
                id,
                name: comp_text(&tag_to_json(name)),
                progress: *progress,
                target: *progress,
                set_at: now,
                color: color(*c),
                overlay: overlay(*o),
                darken: *darken,
                music: *music,
                fog: *fog,
            };
            match self.events.iter_mut().find(|e| e.id == id) {
                Some(slot) => *slot = event,
                None => self.events.push(event),
            }
            return;
        }
        if let BossAction::Remove = packet.action {
            self.events.retain(|e| e.id != id);
            return;
        }
        let Some(e) = self.events.iter_mut().find(|e| e.id == id) else {
            return;
        };
        match &packet.action {
            BossAction::UpdateProgress { progress } => e.set_progress(*progress, now),
            BossAction::UpdateName { name } => e.name = comp_text(&tag_to_json(name)),
            BossAction::UpdateStyle {
                color: c,
                overlay: o,
            } => {
                e.color = color(*c);
                e.overlay = overlay(*o);
            }
            BossAction::UpdateProperties { darken, music, fog } => {
                (e.darken, e.music, e.fog) = (*darken, *music, *fog);
            }
            BossAction::Add { .. } | BossAction::Remove => {}
        }
    }
    /// `GameRenderer.tick` while the level runs.
    pub fn tick_darken(&mut self, running: bool) {
        if !running {
            return;
        }
        self.darken_o = self.darken;
        if self.should_darken() {
            self.darken = (self.darken + 0.05).min(1.0);
        } else if self.darken > 0.0 {
            self.darken = (self.darken - 0.0125).max(0.0);
        }
    }
    /// `GameRenderer.bossOverlayWorldDarkening`.
    pub fn darken_amount(&self, partial: f32) -> f32 {
        let t = partial.clamp(0.0, 1.0);
        self.darken_o + (self.darken - self.darken_o) * t
    }
    pub fn should_darken(&self) -> bool {
        self.events.iter().any(|e| e.darken)
    }
    pub fn should_play_music(&self) -> bool {
        self.events.iter().any(|e| e.music)
    }
    pub fn should_create_world_fog(&self) -> bool {
        self.events.iter().any(|e| e.fog)
    }
    /// The bars `extractRenderState` walks, with the lerped progress.
    pub fn bars(&self, now: u128) -> Vec<BossBar> {
        self.events
            .iter()
            .map(|e| BossBar {
                name: e.name.clone(),
                progress: e.displayed(now),
                color: e.color as usize,
                overlay: e.overlay as usize,
            })
            .collect()
    }
    /// `bossBattle` (the shader-pack uniform, spec 5.2): 0 no bar shows,
    /// 1 a custom bar, 2 the Ender Dragon, 3 the Wither, 4 a raid.
    ///
    /// A boss packet carries no kind, so a shown bar is told by its vanilla
    /// signature. The dragon fight's bar is pink and progress-only, with
    /// boss music and world fog and no darkening (`EnderDragonFight`); the
    /// wither's is purple and progress-only, darkening the screen, with no
    /// music or fog (`WitherBoss` — its UUID is never a fixed one: on a
    /// remote server it is the mob's own bar UUID, here the entity's). The
    /// dragon's published UUID (the game's `stable_uuid` for
    /// `minecraft:ender_dragon`) with its name's translation key also counts
    /// as the dragon, whatever a server did to its style.
    ///
    /// A raid (`Raid.raidEvent`: red, notched in tens, no screen flags) is
    /// only counted with a raid translation key on its name. Red and
    /// notched_10 are `/bossbar` colours and styles any custom bar can
    /// borrow, and a custom bar's literal text can say "Raid" too; neither
    /// makes it the raid bar the game is showing.
    ///
    /// The spec gives one int while several bars can show at once, so a
    /// specific fight outranks a generic bar: dragon over wither over raid
    /// over custom.
    pub fn boss_battle(&self) -> i32 {
        fn rank(kind: i32) -> i32 {
            match kind {
                2 => 4,
                3 => 3,
                4 => 2,
                1 => 1,
                _ => 0,
            }
        }
        self.events
            .iter()
            .map(battle_kind)
            .max_by_key(|&kind| rank(kind))
            .unwrap_or(0)
    }
    /// The bar at `index` of `bars(now)` as `customize_boss_event_progress`
    /// hands it to mods.
    pub fn mod_bar(&self, index: usize, now: u128) -> Option<ModBar> {
        let e = self.events.get(index)?;
        Some(ModBar {
            uuid: e.id,
            name: e.name.clone(),
            progress: e.displayed(now),
            color: mod_api::BossBarColor::ALL[e.color as usize],
            overlay: mod_api::BossBarOverlay::ALL[e.overlay as usize],
            darken_screen: e.darken,
            play_boss_music: e.music,
            create_world_fog: e.fog,
        })
    }
}

/// A raid bar's name keys (`Raid`'s bar titles): the raid itself (also the
/// root of its raiders-remaining line), its victory and its defeat.
fn raid_key(key: Option<&str>) -> bool {
    matches!(
        key,
        Some(
            "event.minecraft.raid"
                | "event.minecraft.raid.raiders_remaining"
                | "event.minecraft.raid.victory.full"
                | "event.minecraft.raid.defeat.full"
        )
    )
}

/// Which `bossBattle` code one shown bar is: see [`BossOverlay::boss_battle`].
/// Colours and overlays are the packet ordinals: pink 0, red 2, purple 5;
/// progress 0, notched_10 2.
fn battle_kind(e: &Event) -> i32 {
    let key = e.name.translation_key();
    let dragon_key = key == Some("entity.minecraft.ender_dragon");
    let wither_key = key == Some("entity.minecraft.wither");
    let raid = raid_key(key);
    // The dragon fight's own bar, published under the game's stable UUID for
    // `minecraft:ender_dragon` (bossbars.rs), with the dragon's name key.
    if dragon_key && e.id == crate::bossbar::stable_uuid("minecraft:ender_dragon") {
        return 2;
    }
    // The vanilla signatures. A custom-named dragon or wither keeps its
    // bar's colours and flags, so the key is not required of them: a bar
    // borrowed through `/bossbar` cannot set music, fog or darkening.
    if e.color == 0 && e.overlay == 0 && !e.darken && e.music && e.fog && !wither_key && !raid {
        return 2;
    }
    if e.color == 5 && e.overlay == 0 && e.darken && !e.music && !e.fog && !dragon_key && !raid {
        return 3;
    }
    if raid && e.color == 2 && e.overlay == 2 && !e.darken && !e.music && !e.fog {
        return 4;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;

    fn add(id: u128, name: &str, progress: f32, darken: bool, fog: bool) -> BossEvent {
        BossEvent {
            id,
            action: BossAction::Add {
                name: Tag::String(name.into()),
                progress,
                color: 5,
                overlay: 0,
                darken,
                music: false,
                fog,
            },
        }
    }
    fn progress(id: u128, progress: f32) -> BossEvent {
        BossEvent {
            id,
            action: BossAction::UpdateProgress { progress },
        }
    }

    #[test]
    fn progress_lerps_over_a_tenth_of_a_second() {
        let mut overlay = BossOverlay::default();
        overlay.apply(&add(1, "W", 0.0, true, false), 0);
        overlay.apply(&progress(1, 1.0), 0);
        assert!((overlay.bars(50)[0].progress - 0.5).abs() < 1.0e-5);
        assert!((overlay.bars(100)[0].progress - 1.0).abs() < 1.0e-5);
        // A new target starts from the value on screen.
        overlay.apply(&progress(1, 0.0), 50);
        assert!((overlay.bars(150)[0].progress - 0.0).abs() < 1.0e-5);
    }

    #[test]
    fn darken_ramps_and_fades() {
        let mut overlay = BossOverlay::default();
        overlay.apply(&add(1, "W", 1.0, true, false), 0);
        overlay.tick_darken(true);
        assert!((overlay.darken_amount(1.0) - 0.05).abs() < 1.0e-5);
        overlay.apply(
            &BossEvent {
                id: 1,
                action: BossAction::Remove,
            },
            0,
        );
        overlay.tick_darken(true);
        assert!((overlay.darken - 0.0375).abs() < 1.0e-5);
        assert!(!overlay.should_play_music());
    }

    #[test]
    fn bars_keep_arrival_order() {
        let mut overlay = BossOverlay::default();
        overlay.apply(&add(2, "b", 1.0, false, true), 0);
        overlay.apply(&add(1, "a", 1.0, false, false), 0);
        overlay.apply(&add(2, "c", 0.5, false, true), 0);
        // An update for a bar this client never got is ignored.
        overlay.apply(&progress(9, 0.5), 0);
        let names: Vec<_> = overlay
            .bars(0)
            .into_iter()
            .map(|b| b.name.plain())
            .collect();
        assert_eq!(names, ["c", "a"]);
        assert!(overlay.should_create_world_fog());
        overlay.apply(
            &BossEvent {
                id: 2,
                action: BossAction::Remove,
            },
            0,
        );
        assert!(!overlay.should_create_world_fog());
    }

    fn bar(
        id: u128,
        name: Tag,
        color: i32,
        overlay: i32,
        darken: bool,
        music: bool,
        fog: bool,
    ) -> BossEvent {
        BossEvent {
            id,
            action: BossAction::Add {
                name,
                progress: 1.0,
                color,
                overlay,
                darken,
                music,
                fog,
            },
        }
    }

    fn translate(key: &str) -> Tag {
        Tag::compound([("translate", Tag::String(key.into()))])
    }

    fn shown(events: &[BossEvent]) -> i32 {
        let mut overlay = BossOverlay::default();
        for event in events {
            overlay.apply(event, 0);
        }
        overlay.boss_battle()
    }

    /// The `bossBattle` codes (spec 5.2) for the bars vanilla shows: none,
    /// custom, the dragon (pink, progress, music and fog), the wither
    /// (purple, progress, darkening) and a raid (red, notched_10, plain).
    #[test]
    fn boss_battle_tells_the_shown_bars_apart() {
        assert_eq!(shown(&[]), 0);
        // A plain custom bar.
        assert_eq!(
            shown(&[bar(
                1,
                Tag::String("Custom".into()),
                6,
                0,
                false,
                false,
                false
            )]),
            1
        );
        assert_eq!(
            shown(&[bar(
                2,
                translate("entity.minecraft.ender_dragon"),
                0,
                0,
                false,
                true,
                true
            )]),
            2
        );
        assert_eq!(
            shown(&[bar(
                3,
                translate("entity.minecraft.wither"),
                5,
                0,
                true,
                false,
                false
            )]),
            3
        );
        assert_eq!(
            shown(&[bar(
                4,
                translate("event.minecraft.raid.victory.full"),
                2,
                2,
                false,
                false,
                false
            )]),
            4
        );
    }

    /// Red and notched_10 with raid-like literal text is a custom bar that
    /// borrowed the raid's look, not the raid: only a raid translation key
    /// on the name counts.
    #[test]
    fn a_raid_lookalike_custom_bar_reads_as_custom() {
        for name in [
            Tag::String("Raid - Victory".into()),
            Tag::String("event.minecraft.raid".into()),
        ] {
            assert_eq!(
                shown(&[bar(1, name, 2, 2, false, false, false)]),
                1,
                "a literal raid name is not the raid bar"
            );
        }
        // The raiders-remaining title keeps the raid key at its root.
        let remaining = Tag::compound([
            ("translate", Tag::String("event.minecraft.raid".into())),
            (
                "extra",
                Tag::List(vec![
                    Tag::String(" - ".into()),
                    translate("event.minecraft.raid.raiders_remaining"),
                ]),
            ),
        ]);
        assert_eq!(shown(&[bar(1, remaining, 2, 2, false, false, false)]), 4);
    }

    /// A custom-named dragon or wither (a remote server's bar, with no fixed
    /// UUID for the wither) keeps its signature; the game's own dragon bar
    /// also counts by its stable UUID with the dragon's key.
    #[test]
    fn custom_named_bosses_keep_their_signature() {
        assert_eq!(
            shown(&[bar(91, Tag::String("Bob".into()), 0, 0, false, true, true)]),
            2
        );
        assert_eq!(
            shown(&[bar(92, Tag::String("Bob".into()), 5, 0, true, false, false)]),
            3
        );
        assert_eq!(
            shown(&[bar(
                crate::bossbar::stable_uuid("minecraft:ender_dragon"),
                translate("entity.minecraft.ender_dragon"),
                6,
                3,
                false,
                false,
                false
            )]),
            2
        );
    }

    /// Several bars at once give one int: a specific fight beats a custom
    /// bar, and the dragon beats the wither beats a raid.
    #[test]
    fn a_specific_fight_beats_a_custom_bar() {
        let custom = bar(1, Tag::String("Custom".into()), 6, 0, false, false, false);
        let raid = bar(
            2,
            translate("event.minecraft.raid"),
            2,
            2,
            false,
            false,
            false,
        );
        let wither = bar(
            3,
            translate("entity.minecraft.wither"),
            5,
            0,
            true,
            false,
            false,
        );
        let dragon = bar(
            4,
            translate("entity.minecraft.ender_dragon"),
            0,
            0,
            false,
            true,
            true,
        );
        assert_eq!(shown(&[custom.clone(), raid.clone()]), 4);
        assert_eq!(shown(&[raid, wither.clone()]), 3);
        assert_eq!(shown(&[wither, dragon.clone()]), 2);
        assert_eq!(shown(&[custom, dragon]), 2);
    }
}
