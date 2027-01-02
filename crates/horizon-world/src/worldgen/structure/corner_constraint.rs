//! A pool element's `corner_constraint` (`CornerConstraint`): the piece is only placed where
//! density functions sampled at the corners of its box are in range.

use serde_json::Value;

use horizon_core::bounding_box::BoundingBox;

use crate::worldgen::DecodeError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Corners {
    Top,
    Bottom,
    All,
}

#[derive(Clone, Debug)]
struct Predicate {
    /// The `density_function` id as JSON: the key its sampler is found by.
    function: String,
    density: [f64; 2],
    padding: i32,
    corners: Corners,
    required: [i32; 2],
}

#[derive(Debug)]
pub struct CornerConstraint {
    /// The list as written, saved back as it was.
    pub(super) source: Value,
    predicates: Vec<Predicate>,
}

/// `InclusiveRange.codec`: one value, `[min, max]` or `{min_inclusive, max_inclusive}`.
fn range(value: &Value) -> Option<[f64; 2]> {
    let bounds = match value {
        Value::Array(list) if list.len() == 2 => [list[0].as_f64()?, list[1].as_f64()?],
        Value::Object(map) => [
            map.get("min_inclusive")?.as_f64()?,
            map.get("max_inclusive")?.as_f64()?,
        ],
        single => [single.as_f64()?; 2],
    };
    (bounds[0] <= bounds[1]).then_some(bounds)
}

impl Predicate {
    fn decode(value: &Value) -> Option<Self> {
        let corners = match value.get("corners") {
            None => Corners::All,
            Some(v) => match v.as_str()? {
                "top" => Corners::Top,
                "bottom" => Corners::Bottom,
                "all" => Corners::All,
                _ => return None,
            },
        };
        let padding = match value.get("padding") {
            None => 0,
            Some(v) => v.as_i64().filter(|p| (0..=8).contains(p))? as i32,
        };
        let required = range(value.get("required_corners")?)?;
        let most = if corners == Corners::All { 8.0 } else { 4.0 };
        if required.iter().any(|v| v.fract() != 0.0) || required[0] < 1.0 || required[1] > most {
            return None;
        }
        Some(Self {
            // `DensityFunction.REFERENCE_CODEC`: an id, never an inline function.
            function: value
                .get("density_function")
                .filter(|v| v.is_string())?
                .to_string(),
            density: range(value.get("acceptable_density")?)?,
            padding,
            corners,
            required: required.map(|v| v as i32),
        })
    }

    /// `DensityPredicate.test`: stops as soon as the answer is known.
    fn test(&self, b: BoundingBox, sample: &mut impl FnMut(&str, [i32; 3]) -> Option<f64>) -> bool {
        let p = self.padding;
        let (min, max) = (b.min.map(|v| v - p), b.max.map(|v| v + p));
        let heights: &[i32] = match self.corners {
            Corners::Top => &[max[1]],
            Corners::Bottom => &[min[1]],
            Corners::All => &[min[1], max[1]],
        };
        let total = 4 * heights.len() as i32;
        let (mut checked, mut matched) = (0, 0);
        for &y in heights {
            for [x, z] in [
                [min[0], min[2]],
                [max[0], min[2]],
                [min[0], max[2]],
                [max[0], max[2]],
            ] {
                // No sampler: a level without noise terrain has nothing to test.
                let Some(value) = sample(&self.function, [x, y, z]) else {
                    return true;
                };
                checked += 1;
                if value >= self.density[0] && value <= self.density[1] {
                    matched += 1;
                    if matched > self.required[1] {
                        return false;
                    }
                }
                if matched + (total - checked) < self.required[0] {
                    return false;
                }
            }
        }
        true
    }
}

impl CornerConstraint {
    pub(super) fn decode(value: &Value) -> Result<Self, DecodeError> {
        let predicates = value
            .as_array()
            .filter(|list| (1..=10).contains(&list.len()))
            .and_then(|list| list.iter().map(Predicate::decode).collect())
            .ok_or(DecodeError::Field("corner_constraint"))?;
        Ok(Self {
            source: value.clone(),
            predicates,
        })
    }

    /// `CornerConstraint.test`: every predicate passes for a piece in `bounds`.
    pub(super) fn test(
        &self,
        bounds: BoundingBox,
        mut sample: impl FnMut(&str, [i32; 3]) -> Option<f64>,
    ) -> bool {
        self.predicates.iter().all(|p| p.test(bounds, &mut sample))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bottom_corners_of_the_padded_box_decide() {
        let constraint = CornerConstraint::decode(&json!([{
            "density_function": "minecraft:overworld/final_density",
            "acceptable_density": {"min_inclusive": -64, "max_inclusive": 0},
            "padding": 1,
            "corners": "bottom",
            "required_corners": 2
        }]))
        .unwrap();
        let bounds = BoundingBox::new([0, 10, 0], [4, 20, 4]);
        // Open west of `edge`: two of the four bottom corners, then all four.
        let open_west_of = |edge: i32| {
            constraint.test(bounds, |_, [x, y, _]| {
                assert_eq!(y, 9);
                Some(if x < edge { -1.0 } else { 1.0 })
            })
        };
        assert!(open_west_of(0));
        assert!(!open_west_of(6));
        assert!(!open_west_of(-1));
    }
}
