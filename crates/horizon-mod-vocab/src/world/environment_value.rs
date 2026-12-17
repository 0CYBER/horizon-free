//! What a level's environment attribute holds (`EnvironmentAttributeSystem.getValue`).

/// The value of an environment attribute, read by `LevelRef::environment_value`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EnvironmentValue {
    /// `gameplay/water_evaporates`, `gameplay/fast_lava` and the other yes-or-no attributes.
    Bool(bool),
    /// `gameplay/eyeblossom_open`: a `TriState`, None for its `DEFAULT`.
    TriState(Option<bool>),
    /// A number (`visual/star_brightness`), or an angle in degrees (`visual/sun_angle`).
    Float(f32),
    /// A colour without alpha (`visual/sky_color`, `visual/fog_color`): red, green and blue, 0 to 1.
    Rgb([f32; 3]),
    /// A colour with alpha (`visual/cloud_color`): red, green, blue and alpha, 0 to 1.
    Rgba([f32; 4]),
    /// `visual/moon_phase`.
    MoonPhase(MoonPhase),
}

/// `MoonPhase`, in vanilla's order: the moon is full on the first night.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: vanilla's eight phases
#[derive(horizon_mod_api_macros::Wire)]
pub enum MoonPhase {
    /// `full_moon`, 0: the first night.
    FullMoon,
    /// `waning_gibbous`, 1.
    WaningGibbous,
    /// `third_quarter`, 2.
    ThirdQuarter,
    /// `waning_crescent`, 3.
    WaningCrescent,
    /// `new_moon`, 4.
    NewMoon,
    /// `waxing_crescent`, 5.
    WaxingCrescent,
    /// `first_quarter`, 6.
    FirstQuarter,
    /// `waxing_gibbous`, 7.
    WaxingGibbous,
}

impl MoonPhase {
    /// `MoonPhase.values()`.
    pub const ALL: [Self; 8] = [
        Self::FullMoon,
        Self::WaningGibbous,
        Self::ThirdQuarter,
        Self::WaningCrescent,
        Self::NewMoon,
        Self::WaxingCrescent,
        Self::FirstQuarter,
        Self::WaxingGibbous,
    ];
    /// `MoonPhase.index`: 0 for the full moon, 4 for the new moon.
    pub fn index(self) -> u32 {
        self as u32
    }
    /// `MoonPhase.getSerializedName`, as data packs write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::FullMoon => "full_moon",
            Self::WaningGibbous => "waning_gibbous",
            Self::ThirdQuarter => "third_quarter",
            Self::WaningCrescent => "waning_crescent",
            Self::NewMoon => "new_moon",
            Self::WaxingCrescent => "waxing_crescent",
            Self::FirstQuarter => "first_quarter",
            Self::WaxingGibbous => "waxing_gibbous",
        }
    }
}
