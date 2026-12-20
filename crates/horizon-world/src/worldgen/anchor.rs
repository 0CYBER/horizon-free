//! Vertical anchors and their generation bounds in Java Edition 26.4.
use super::{DecodeError, Object, int_range};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldGenerationContext {
    pub min_y: i32,
    pub height: i32,
    pub sea_level: i32,
}
impl WorldGenerationContext {
    pub const fn new(min_y: i32, height: i32, sea_level: i32) -> Self {
        Self {
            min_y,
            height,
            sea_level,
        }
    }

    /// Vanilla combines the two minima and heights independently. This is
    /// deliberately different from intersecting the two vertical intervals.
    pub fn with_generator(
        level_min: i32,
        level_height: i32,
        generator_min: i32,
        generator_height: i32,
        generator_sea_level: i32,
    ) -> Self {
        Self::new(
            level_min.max(generator_min),
            level_height.min(generator_height),
            generator_sea_level,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalAnchor {
    Absolute(i32),
    AboveBottom(i32),
    BelowTop(i32),
    RelativeToSeaLevel(i32),
}
impl VerticalAnchor {
    pub const BOTTOM: Self = Self::AboveBottom(0);
    pub const TOP: Self = Self::BelowTop(0);
    pub const SEA_LEVEL: Self = Self::RelativeToSeaLevel(0);

    /// Runtime anchors accept every signed integer, with Java wrapping.
    pub fn resolve(self, context: WorldGenerationContext) -> i32 {
        match self {
            Self::Absolute(y) => y,
            Self::AboveBottom(offset) => context.min_y.wrapping_add(offset),
            Self::BelowTop(offset) => context
                .height
                .wrapping_sub(1)
                .wrapping_add(context.min_y)
                .wrapping_sub(offset),
            Self::RelativeToSeaLevel(offset) => context.sea_level.wrapping_add(offset),
        }
    }

    pub fn from_json(json: &str) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        // Since 26.4 the codec is ExtraCodecs.singleKeyDispatch: the object
        // must hold exactly one entry, its key names the anchor type (an
        // unknown key fails), and its value is the offset in range. Extra or
        // missing entries, and a bad offset, are errors with no fallback.
        if object.len() != 1 {
            return Err(DecodeError::Field("vertical anchor"));
        }
        let (name, raw) = object.iter().next().unwrap();
        let (field, make): (&'static str, fn(i32) -> Self) = match name.as_str() {
            "absolute" => ("absolute", Self::Absolute),
            "above_bottom" => ("above_bottom", Self::AboveBottom),
            "below_top" => ("below_top", Self::BelowTop),
            "relative_to_sea_level" => ("relative_to_sea_level", Self::RelativeToSeaLevel),
            _ => return Err(DecodeError::Field("vertical anchor")),
        };
        Ok(make(int_range(raw, field, -2032, 2031)?))
    }

    /// Encode through the same field bounds as the vanilla codec. Constructed
    /// runtime anchors can resolve successfully while failing this validation.
    pub fn to_json(self) -> Result<String, DecodeError> {
        let (name, value) = match self {
            Self::Absolute(y) => ("absolute", y),
            Self::AboveBottom(offset) => ("above_bottom", offset),
            Self::BelowTop(offset) => ("below_top", offset),
            Self::RelativeToSeaLevel(offset) => ("relative_to_sea_level", offset),
        };
        if !(-2032..=2031).contains(&value) {
            return Err(DecodeError::Field("vertical anchor"));
        }
        Ok(format!("{{\"{name}\":{value}}}"))
    }
}
