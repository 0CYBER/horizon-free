//! Touch buttons a mod adds to the touch layout (`#9134` H1): the game draws them
//! beside the player's own buttons and the mod reads them back with their effective
//! placements (`ClientInputClientHost::touch_buttons`).

/// Longest touch button id, in bytes.
pub const TOUCH_BUTTON_ID_MAX: usize = 64;

/// The token of a button that has no key yet: it sends nothing. The layout keeps
/// it, and it reads back as not visible. Same value as the render crate's
/// `touch::custom::UNASSIGNED`.
pub const TOUCH_BUTTON_UNASSIGNED: &str = "key.keyboard.unknown";

/// The touch layout mode the player saved: which placements of a button apply.
/// Mirrors the render crate's `touch::layout::Mode`, in the same order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TouchMode {
    /// A joystick moves; attack and use act on the crosshair.
    #[default]
    Crosshair,
    /// A joystick moves; tapping the world attacks or uses what was tapped.
    Tap,
    /// A D-pad moves; tapping the world acts on it (or the crosshair, split).
    Dpad,
}

/// Where one touch button sits on the screen, in one layout mode: its centre as a
/// fraction of the surface width (x) and height (y), its size as a fraction of the
/// surface height, and its opacity. A registered placement follows the player's
/// layout range: each centre coordinate is 0.025..=0.975, size is 0.045..=0.45,
/// and opacity is above 0.0 and at most 1.0. The game also clamps what it draws
/// to the screen, as it does the player's own buttons.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TouchPlacement {
    /// Centre of the button, as a fraction of the surface width (x) and height (y).
    pub center: [f32; 2],
    /// Button size as a fraction of the surface height.
    pub size: f32,
    /// Opacity of the button, above 0.0 (visible) to 1.0 (opaque).
    pub opacity: f32,
}

impl TouchPlacement {
    /// A placement centred at (`x`, `y`) with `size` and `opacity`.
    pub fn new(x: f32, y: f32, size: f32, opacity: f32) -> Self {
        Self {
            center: [x, y],
            size,
            opacity,
        }
    }
}

/// A touch button a mod registers with `Registrar::register_touch_button`: its id
/// (unique within the mod), what it fires, the label drawn on it, and where it
/// sits in each layout mode.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TouchButtonSpec {
    /// The button's id, unique within its mod (`zoom`).
    pub id: String,
    /// What the button fires: a key mapping id this mod registered, or a
    /// `key.keyboard.*` / `action:*` token the touch layer understands.
    pub key: String,
    /// The label drawn on the button.
    pub label: String,
    /// Per-mode placements, in `[crosshair, tap, dpad]` order. `None` asks the
    /// engine for a grid slot.
    pub placements: Option<[TouchPlacement; 3]>,
}

/// Why a touch button was refused at registration.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TouchButtonError {
    /// The mod registered a button with this id already.
    Duplicate(String),
    /// A bare `key` that names no key mapping this mod registered.
    UnknownKey(String),
    /// The id is empty.
    EmptyId,
    /// The id is too long, or holds another character than `a-z`, `0-9`, `_` and `-`.
    InvalidId(String),
    /// The label is empty.
    EmptyLabel,
    /// The key is empty.
    EmptyKey,
    /// A placement is outside the player's layout range: a centre coordinate
    /// outside 0.025..=0.975, a size outside 0.045..=0.45, or an opacity that
    /// is not above 0.0 and at most 1.0.
    InvalidPlacement,
}

impl std::fmt::Display for TouchButtonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Duplicate(id) => write!(f, "touch button {id:?} is registered twice"),
            Self::UnknownKey(key) => write!(f, "no key mapping of this mod is named {key:?}"),
            Self::EmptyId => f.write_str("a touch button's id is empty"),
            Self::InvalidId(id) => write!(f, "invalid touch button id {id:?}"),
            Self::EmptyLabel => f.write_str("a touch button's label is empty"),
            Self::EmptyKey => f.write_str("a touch button's key is empty"),
            Self::InvalidPlacement => {
                f.write_str("a touch button's placement is outside the screen or out of range")
            }
        }
    }
}

impl std::error::Error for TouchButtonError {}

impl TouchButtonSpec {
    /// A button with `id` firing `key` and labelled `label`, placed by the engine.
    pub fn new(id: impl Into<String>, key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            key: key.into(),
            label: label.into(),
            placements: None,
        }
    }

    /// Placements for each mode, in `[crosshair, tap, dpad]` order.
    pub fn placements(mut self, placements: [TouchPlacement; 3]) -> Self {
        self.placements = Some(placements);
        self
    }

    /// Whether `key` is token-shaped (`key.*` or `action:*`), rather than a
    /// plain key mapping id of this mod. An explicit `key.keyboard.*` or
    /// `action:*` token is taken literally by the registrar and the merge;
    /// any other token-shaped id (say `key.zoom`) reaches a same-named
    /// mapping first, and is only taken as given when no mapping answers.
    pub fn key_is_token(&self) -> bool {
        self.key.starts_with("key.") || self.key.starts_with("action:")
    }

    /// Whether the registrar takes it: the id's form, a key, a label, and
    /// placements in range. Whether a bare `key` names a mapping this mod
    /// registered is the registrar's check (`TouchButtonError::UnknownKey`),
    /// not this one.
    pub fn check(&self) -> Result<(), TouchButtonError> {
        if self.id.is_empty() {
            return Err(TouchButtonError::EmptyId);
        }
        let id_ok = self.id.len() <= TOUCH_BUTTON_ID_MAX
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b));
        if !id_ok {
            return Err(TouchButtonError::InvalidId(self.id.clone()));
        }
        if self.key.is_empty() {
            return Err(TouchButtonError::EmptyKey);
        }
        if self.label.is_empty() {
            return Err(TouchButtonError::EmptyLabel);
        }
        if let Some(placements) = &self.placements {
            for placement in placements {
                let centre_ok = placement
                    .center
                    .iter()
                    .all(|c| (0.025..=0.975).contains(c));
                let size_ok = (0.045..=0.45).contains(&placement.size);
                let opacity_ok = placement.opacity > 0.0 && placement.opacity <= 1.0;
                if !(centre_ok && size_ok && opacity_ok) {
                    return Err(TouchButtonError::InvalidPlacement);
                }
            }
        }
        Ok(())
    }
}

/// One of the calling mod's touch buttons as the game merged it into the layout:
/// the id, what it fires and the label it registered, its effective placement for
/// the current mode (saved placement, mirrored for left hands, scaled by the
/// player's button scale, kept on screen), and whether it is shown. A button
/// whose key is unassigned reads back as not visible.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TouchButtonView {
    /// The button's id within its mod.
    pub id: String,
    /// What the button fires, as the touch layer understands it.
    pub key: String,
    /// The label drawn on the button.
    pub label: String,
    /// Its effective placement for the current mode.
    pub placement: TouchPlacement,
    /// Whether the button is shown: false when its key is unassigned.
    pub visible: bool,
}

impl TouchButtonView {
    /// A view of a button with its effective placement and visibility.
    pub fn new(
        id: impl Into<String>,
        key: impl Into<String>,
        label: impl Into<String>,
        placement: TouchPlacement,
        visible: bool,
    ) -> Self {
        Self {
            id: id.into(),
            key: key.into(),
            label: label.into(),
            placement,
            visible,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Reader, Writer};

    fn roundtrip<T: crate::wire::Wire + PartialEq + std::fmt::Debug>(value: &T) {
        let mut out = Writer::new();
        out.put(value);
        let mut input = Reader::new(out.bytes());
        assert_eq!(input.take::<T>().unwrap(), *value);
        for end in 0..out.bytes().len() {
            assert!(
                Reader::new(&out.bytes()[..end]).take::<T>().is_err(),
                "a truncated encoding must not decode"
            );
        }
    }

    #[test]
    fn a_button_that_cannot_work_is_refused_with_its_reason() {
        assert_eq!(
            TouchButtonSpec::new("", "zoom", "Zoom").check(),
            Err(TouchButtonError::EmptyId)
        );
        for id in ["Zoom", "a/b", "a.b", &"i".repeat(TOUCH_BUTTON_ID_MAX + 1)] {
            assert_eq!(
                TouchButtonSpec::new(id, "zoom", "Zoom").check(),
                Err(TouchButtonError::InvalidId(id.to_string())),
                "{id:?}"
            );
        }
        assert_eq!(
            TouchButtonSpec::new("zoom", "", "Zoom").check(),
            Err(TouchButtonError::EmptyKey)
        );
        assert_eq!(
            TouchButtonSpec::new("zoom", "zoom", "").check(),
            Err(TouchButtonError::EmptyLabel)
        );
        let bad = |placement| {
            TouchButtonSpec::new("zoom", "zoom", "Zoom")
                .placements([placement; 3])
                .check()
        };
        assert_eq!(
            bad(TouchPlacement::new(1.5, 0.5, 0.1, 0.65)),
            Err(TouchButtonError::InvalidPlacement)
        );
        assert_eq!(
            bad(TouchPlacement::new(0.5, -0.1, 0.1, 0.65)),
            Err(TouchButtonError::InvalidPlacement)
        );
        assert_eq!(
            bad(TouchPlacement::new(0.5, 0.5, 0.0, 0.65)),
            Err(TouchButtonError::InvalidPlacement)
        );
        assert_eq!(
            bad(TouchPlacement::new(0.5, 0.5, 0.1, 1.5)),
            Err(TouchButtonError::InvalidPlacement)
        );
        assert_eq!(
            bad(TouchPlacement::new(f32::NAN, 0.5, 0.1, 0.65)),
            Err(TouchButtonError::InvalidPlacement)
        );
        for placement in [
            TouchPlacement::new(0.0, 0.5, 0.1, 0.65),
            TouchPlacement::new(1.0, 0.5, 0.1, 0.65),
            TouchPlacement::new(0.5, 0.024, 0.1, 0.65),
            TouchPlacement::new(0.5, 0.976, 0.1, 0.65),
            TouchPlacement::new(0.5, 0.5, 0.044, 0.65),
            TouchPlacement::new(0.5, 0.5, 0.451, 0.65),
            TouchPlacement::new(0.5, 0.5, 1.0, 0.65),
            TouchPlacement::new(0.5, 0.5, 0.1, 0.0),
        ] {
            assert_eq!(
                bad(placement),
                Err(TouchButtonError::InvalidPlacement),
                "{placement:?}"
            );
        }
        assert_eq!(
            TouchButtonSpec::new("zoom-2_x", "zoom", "Zoom")
                .placements([
                    TouchPlacement::new(0.025, 0.975, 0.045, 1.0),
                    TouchPlacement::new(0.975, 0.025, 0.45, 0.65),
                    TouchPlacement::new(0.8, 0.6, 0.1, 0.65),
                ])
                .check(),
            Ok(())
        );
    }

    #[test]
    fn the_new_types_roundtrip_over_the_wire() {
        roundtrip(&TouchMode::Crosshair);
        roundtrip(&TouchMode::Tap);
        roundtrip(&TouchMode::Dpad);
        roundtrip(&TouchPlacement::new(0.8, 0.6, 0.105, 0.65));
        roundtrip(&TouchButtonSpec::new("zoom", "zoom", "Zoom"));
        roundtrip(
            &TouchButtonSpec::new("jump", "key.keyboard.space", "Jump").placements([
                TouchPlacement::new(0.9, 0.8, 0.16, 0.65),
                TouchPlacement::new(0.9, 0.8, 0.16, 0.65),
                TouchPlacement::new(0.9, 0.78, 0.14, 0.65),
            ]),
        );
        roundtrip(&TouchButtonError::UnknownKey("zoom".into()));
        roundtrip(&TouchButtonError::InvalidPlacement);
        roundtrip(&TouchButtonView::new(
            "zoom",
            "key.keyboard.z",
            "Zoom",
            TouchPlacement::new(0.8, 0.6, 0.105, 0.65),
            true,
        ));
    }
}
