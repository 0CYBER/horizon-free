//! The "Mod audio streams" extra in Horizon Extras (Sound section): on by default, written to
//! `horizon-extras.txt` only when turned off. Drives `horizon_platform::sound::set_mod_audio_gain`.
use horizon_platform::hooks::seat;
use horizon_platform::pages::{Act, Label, Page, Place, Row};
use horizon_platform::settings::Store;
use horizon_platform::sound;
use std::sync::atomic::{AtomicBool, Ordering};

const KEY: &str = "modAudioStreams";
const LABEL: &str = "horizon.extras.mod_audio_streams";
const ABOUT: &str = "horizon.extras.mod_audio_streams.tooltip";

static ENABLED: AtomicBool = AtomicBool::new(true);

fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    sound::set_mod_audio_gain(if on { 1.0 } else { 0.0 });
}

/// `modAudioStreams` in `horizon-extras.txt`, written only when turned off.
pub static SETTING: Setting = Setting;

pub struct Setting;

impl Store for Setting {
    fn file(&self) -> &'static str {
        "horizon-extras.txt"
    }
    fn owns(&self, key: &str) -> bool {
        key == KEY
    }
    fn defaults(&self) {
        if seat() == 0 {
            set_enabled(true);
        }
    }
    fn load(&self, _key: &str, value: &str) {
        if seat() == 0
            && let Ok(on) = value.parse()
        {
            set_enabled(on);
        }
    }
    fn save(&self, line: &mut dyn FnMut(&str, &str)) {
        if seat() == 0 {
            line(KEY, if enabled() { "true" } else { "false" });
        }
    }
    fn is_default(&self) -> bool {
        seat() != 0 || enabled()
    }
}

/// Its row on the Extras page, in the Sound group.
pub static SECTION: Section = Section;

pub struct Section;

impl Page for Section {
    fn id(&self) -> &'static str {
        "horizon-official.mod_audio"
    }
    fn title(&self) -> &'static str {
        "horizon.extras.header.sound"
    }
    fn place(&self) -> Place {
        Place::Extras
    }
    fn rows(&self, rows: &mut Vec<Row>) {
        if seat() != 0 {
            return;
        }
        rows.push(Row::Toggle {
            label: LABEL,
            on: enabled(),
        });
    }
    fn act(&self, row: usize, act: Act) {
        if seat() == 0 && row == 0 && matches!(act, Act::Press | Act::PressBack) {
            set_enabled(!enabled());
        }
    }
    fn tooltip(&self, _row: usize) -> Option<Label> {
        Some(Label::Key(ABOUT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_defaults_on_and_only_writes_when_off() {
        SETTING.defaults();
        assert!(SETTING.is_default());
        assert_eq!(sound::mod_audio_gain(), 1.0);
        SETTING.load(KEY, "false");
        assert!(!SETTING.is_default());
        assert_eq!(sound::mod_audio_gain(), 0.0);
        let mut saved = Vec::new();
        SETTING.save(&mut |k, v| saved.push((k.to_owned(), v.to_owned())));
        assert_eq!(saved, vec![(KEY.to_owned(), "false".to_owned())]);
        SECTION.act(0, Act::Press);
        assert!(SETTING.is_default());
        assert_eq!(sound::mod_audio_gain(), 1.0);
    }
}
