//! The arithmetic `context_int_provider` and `context_float_provider` types
//! for both loot evaluators: each folds the values its fields draw, in field
//! order. Where vanilla throws (a result that is no `int`, a division by
//! zero), the provider's `getInt` answers 0. A `mul` multiplies `long`s, which
//! wrap as in Java; only its result is checked, as `/compute` does.
use crate::environment_attributes::{self, Attribute};
use horizon_core::identifier::full;
use serde_json::Value;

/// A holder in either provider registry, evaluated with the same place
/// and random stream as the referring provider.
pub fn named<T>(id: &str, int: bool, draw: impl FnOnce(&Value) -> T) -> Option<T> {
    let place = super::current_native_loot_place()?;
    let level = place.level.as_ref()?;
    let (registry, values) = if int {
        ("context_int_provider", &level.int_providers)
    } else {
        ("context_float_provider", &level.float_providers)
    };
    let id = full(id);
    let value = values.get(id.as_ref())?;
    let _depth = super::nesting::enter()?;
    let _active = super::nesting::follow(registry, &id)?;
    Some(draw(value))
}

/// `EnvironmentAttributeValue.ATTRIBUTE_CODEC`: INTEGER alone converts to
/// an int. None of the 26.4.1 registrations use it. A float or angle needs
/// an explicit `from_float` around the provider to supply an int.
pub fn number_attribute(id: &str, int: bool) -> Result<&'static Attribute, String> {
    let id = full(id);
    let attribute = environment_attributes::attribute(&id).ok_or_else(|| format!(
        "Unknown registry key in ResourceKey[minecraft:root / minecraft:environment_attribute]: {id}"
    ))?;
    if int {
        Err(format!("{id} cannot be converted to an integer"))
    } else if !attribute.numeric() {
        Err(format!("{id} cannot be converted to a float"))
    } else {
        Ok(attribute)
    }
}

/// `EnvironmentAttributeValue.getAsFloat`.
pub fn environment_float(v: &Value, place: Option<&super::LootPlace>) -> Option<f32> {
    let attribute = number_attribute(v["attribute"].as_str()?, false).ok()?;
    let value = match place {
        Some(place) => place.environment_value(attribute),
        None => attribute.default_value(),
    };
    match value? {
        environment_attributes::Value::Float(value) => Some(value),
        _ => None,
    }
}

fn kind(v: &Value) -> &str {
    let kind = v["type"].as_str().unwrap_or("");
    kind.strip_prefix("minecraft:").unwrap_or(kind)
}

fn inputs(v: &Value) -> &[Value] {
    match &v["inputs"] {
        Value::Array(list) => list,
        Value::Null => &[],
        one => std::slice::from_ref(one),
    }
}

/// `v` as an arithmetic int provider, or None when it is another type.
pub fn int(v: &Value, mut draw: impl FnMut(&Value) -> i32) -> Option<i32> {
    let result = match kind(v) {
        // An invalid int provider must never fall back to rounding a float.
        "environment_attribute" => None,
        "add" => i32::try_from(inputs(v).iter().map(|x| i64::from(draw(x))).sum::<i64>()).ok(),
        "mul" => {
            let product = |a: i64, x: &Value| a.wrapping_mul(i64::from(draw(x)));
            i32::try_from(inputs(v).iter().fold(1, product)).ok()
        }
        "avg" => {
            let sum: i64 = inputs(v).iter().map(|x| i64::from(draw(x))).sum();
            sum.checked_div(inputs(v).len() as i64).map(|n| n as i32)
        }
        "min" => Some(inputs(v).iter().map(draw).fold(i32::MAX, i32::min)),
        "max" => Some(inputs(v).iter().map(draw).fold(i32::MIN, i32::max)),
        k @ ("sub" | "div" | "mod" | "floor_div" | "floor_mod") => {
            let (a, b) = (draw(&v["left"]), draw(&v["right"]));
            match k {
                "sub" => a.checked_sub(b),
                _ if b == 0 => None,
                // `Math.divideExact`: MIN / -1 is no `int`.
                "div" => a.checked_div(b),
                "mod" => Some(a.wrapping_rem(b)),
                k => {
                    // Math.floorDiv and Math.floorMod round toward negative infinity.
                    let (a, b) = (i64::from(a), i64::from(b));
                    let down = i64::from(a % b != 0 && (a < 0) != (b < 0));
                    let quotient = a / b - down;
                    let result = if k == "floor_div" {
                        quotient
                    } else {
                        a - quotient * b
                    };
                    i32::try_from(result).ok()
                }
            }
        }
        "pow" => {
            let (base, exponent) = (draw(&v["base"]), draw(&v["exponent"]));
            u32::try_from(exponent)
                .ok()
                .filter(|&e| base != 0 || e != 0)
                .and_then(|e| base.checked_pow(e))
        }
        "abs" => draw(&v["input"]).checked_abs(),
        "negate" => draw(&v["input"]).checked_neg(),
        _ => return None,
    };
    Some(result.unwrap_or(0))
}

/// `from_float`: truncated toward zero, or 0 where the value is no `int`.
pub fn from_float(value: f32) -> i32 {
    // The cast saturates past `i64`, which `try_from` then refuses; NaN is 0.
    i32::try_from(value as i64).unwrap_or(0)
}

/// `v` as an arithmetic float provider, or None when it is another type.
pub fn float(v: &Value, mut draw: impl FnMut(&Value) -> f32) -> Option<f32> {
    let result = match kind(v) {
        "environment_attribute" => {
            environment_float(v, super::current_native_loot_place().as_deref()).unwrap_or(0.0)
        }
        "add" => inputs(v).iter().fold(0.0, |a, x| a + draw(x)),
        "mul" => inputs(v).iter().fold(1.0, |a, x| a * draw(x)),
        "avg" => inputs(v).iter().fold(0.0, |a, x| a + draw(x)) / inputs(v).len() as f32,
        "length" => inputs(v)
            .iter()
            .map(draw)
            .fold(0.0f32, |a, x| a + x * x)
            .sqrt(),
        "min" => inputs(v).iter().map(draw).fold(f32::MAX, f32::min),
        "max" => inputs(v).iter().map(draw).fold(-f32::MAX, f32::max),
        "sub" => draw(&v["left"]) - draw(&v["right"]),
        "div" => draw(&v["left"]) / draw(&v["right"]),
        "mod" => {
            // The right side is drawn first; the left is not drawn for a 0.
            let right = draw(&v["right"]);
            if right == 0.0 {
                f32::NAN
            } else {
                draw(&v["left"]) % right
            }
        }
        "pow" => {
            let (base, exponent) = (draw(&v["base"]), draw(&v["exponent"]));
            if base == 0.0 && exponent == 0.0 {
                f32::NAN
            } else {
                horizon_core::jmath::pow(f64::from(base), f64::from(exponent)) as f32
            }
        }
        "abs" => draw(&v["input"]).abs(),
        "negate" => -draw(&v["input"]),
        "floor" => draw(&v["input"]).floor(),
        // Mth.ceil returns an int.
        "ceil" => draw(&v["input"]).ceil() as i32 as f32,
        "round" => horizon_core::jmath::round_f32(draw(&v["input"])) as f32,
        "truncate" => draw(&v["input"]).trunc(),
        "sqrt" => draw(&v["input"]).sqrt(),
        "sin" => horizon_core::geometry::trig::sin(f64::from(draw(&v["input"]))),
        "cos" => horizon_core::geometry::trig::cos(f64::from(draw(&v["input"]))),
        _ => return None,
    };
    Some(if result.is_finite() { result } else { 0.0 })
}

/// Whether a loot table's evaluator can read `range`: one int provider, or a
/// `min` and `max` of them. It reads a provider it does not know as 0, which a
/// check must not take for a bound.
pub fn readable_range(range: &Value) -> bool {
    readable_bounds(range, true)
}

fn readable_bounds(range: &Value, int: bool) -> bool {
    if range.is_number() || range.is_string() || range.get("type").is_some() {
        return readable(range, int);
    }
    range.is_object()
        && ["min", "max"]
            .iter()
            .all(|key| range[*key].is_null() || readable(&range[*key], int))
}

// A condition can itself choose a branch by drawing a provider.
fn readable_condition(c: &Value) -> bool {
    if let Some(terms) = c.as_array() {
        return terms.iter().all(readable_condition);
    }
    match kind(c) {
        "inverted" => readable_condition(&c["term"]),
        "all_of" | "any_of" => readable_condition(&c["terms"]),
        "int_value_check" | "float_value_check" => {
            let int = kind(c) == "int_value_check";
            readable(&c["value"], int) && readable_bounds(&c["test"], int)
        }
        "random_chance" => readable(&c["chance"], false),
        "time_check" => readable_range(&c["value"]),
        "entity_scores" => c["scores"]
            .as_object()
            .is_some_and(|scores| scores.values().all(readable_range)),
        _ => true,
    }
}

/// Whether the provider `v`, an int or a float one, and all it draws from are
/// of types the evaluator knows.
fn readable(v: &Value, int: bool) -> bool {
    if let Some(id) = v.as_str() {
        return named(id, int, |v| readable(v, int)).unwrap_or(false);
    }
    if v.is_number() {
        return true;
    }
    let fields = |keys: &[&str], int: bool| keys.iter().all(|key| readable(&v[*key], int));
    let optional = |key: &str| v.get(key).is_none_or(|value| readable(value, int));
    match kind(v) {
        "environment_attribute" => v["attribute"]
            .as_str()
            .is_some_and(|id| number_attribute(id, int).is_ok()),
        "constant" => fields(&["value"], int),
        "uniform" => fields(&["min", "max"], int),
        "binomial" => int && fields(&["n"], true) && fields(&["p"], false),
        "enchantment_level" => true,
        "from_float" => int && fields(&["input"], false),
        "from_int" => !int && fields(&["input"], true),
        "conditional" => {
            readable_condition(&v["condition"])
                && readable(&v["on_true"], int)
                && optional("on_false")
        }
        "number_dispatcher" => {
            optional("default")
                && v["cases"].as_array().is_some_and(|cases| {
                    cases.iter().all(|case| {
                        readable_condition(&case["condition"]) && readable(&case["value"], int)
                    })
                })
        }
        "weighted_list" => v["distribution"]
            .as_array()
            .is_some_and(|entries| entries.iter().all(|entry| readable(&entry["data"], int))),
        "add" | "mul" | "avg" | "min" | "max" => inputs(v).iter().all(|x| readable(x, int)),
        "length" => !int && inputs(v).iter().all(|x| readable(x, int)),
        "sub" | "div" | "mod" => fields(&["left", "right"], int),
        "floor_div" | "floor_mod" => int && fields(&["left", "right"], int),
        "pow" => fields(&["base", "exponent"], int),
        "abs" | "negate" => fields(&["input"], int),
        "floor" | "ceil" | "round" | "truncate" | "sqrt" | "sin" | "cos" => {
            !int && fields(&["input"], int)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    fn int(v: &Value) -> i32 {
        v.as_i64()
            .map_or_else(|| super::int(v, int).expect("arithmetic"), |n| n as i32)
    }
    fn float(v: &Value) -> f32 {
        v.as_f64()
            .map_or_else(|| super::float(v, float).expect("arithmetic"), |n| n as f32)
    }

    #[test]
    fn int_providers_follow_java_arithmetic() {
        let two = |kind: &str, left: i32, right: i32| json!({"type":format!("minecraft:{kind}"),"left":left,"right":right});
        for (provider, expected) in [
            (
                json!({"type":"minecraft:add","inputs":[1, two("sub", 7, 2), 3]}),
                9,
            ),
            (json!({"type":"minecraft:mul","inputs":[4, -3]}), -12),
            (json!({"type":"minecraft:avg","inputs":[1, 2, 6]}), 3),
            (json!({"type":"minecraft:max","inputs":[1, 5, 2]}), 5),
            (json!({"type":"minecraft:min","inputs":[4, 1, 2]}), 1),
            (two("div", -7, 2), -3),
            (two("mod", -7, 2), -1),
            (two("floor_div", -7, 2), -4),
            (two("floor_mod", -7, 2), 1),
            (two("floor_mod", 7, -2), -1),
            (json!({"type":"minecraft:pow","base":2,"exponent":10}), 1024),
            (json!({"type":"minecraft:abs","input":-4}), 4),
            // What vanilla throws on reads as 0.
            (two("div", 1, 0), 0),
            (two("div", i32::MIN, -1), 0),
            (two("sub", i32::MIN, 1), 0),
            (json!({"type":"minecraft:pow","base":2,"exponent":40}), 0),
        ] {
            assert_eq!(int(&provider), expected, "{provider}");
        }
    }

    #[test]
    fn float_providers_follow_java_arithmetic() {
        for (provider, expected) in [
            (json!({"type":"minecraft:add","inputs":[0.5, 0.25]}), 0.75),
            (json!({"type":"minecraft:avg","inputs":[1.0, 2.0]}), 1.5),
            (json!({"type":"minecraft:length","inputs":[3.0, 4.0]}), 5.0),
            (json!({"type":"minecraft:div","left":1.0,"right":4.0}), 0.25),
            (json!({"type":"minecraft:round","input":-1.5}), -1.0),
            (json!({"type":"minecraft:truncate","input":-1.5}), -1.0),
            (json!({"type":"minecraft:div","left":1.0,"right":0.0}), 0.0),
        ] {
            assert_eq!(float(&provider), expected, "{provider}");
        }
    }

    /// `Mth.ceil` is an `int`, and a float past an `int` is refused, not cut.
    #[test]
    fn floats_past_an_int_convert_as_compute_does() {
        let ceil = json!({"type":"minecraft:ceil","input":1e30});
        assert_eq!(float(&ceil), 2147483648.0);
        for (value, expected) in [
            (4.5, 4),
            (-4.5, -4),
            (-2147483648.0, i32::MIN),
            (2147483648.0, 0),
            (f32::INFINITY, 0),
            (f32::NAN, 0),
        ] {
            assert_eq!(super::from_float(value), expected, "{value}");
        }
    }
}
