//! `/compute` (ComputeCommand): context number providers
//! (`context_int_provider`, `context_float_provider`) evaluated in a loot
//! context of the source, optionally with a block or a target entity.

use super::host::{CommandHost, R};
use horizon_client::{
    command::{Arg, CommandError, Context},
    text::Text,
};
use horizon_core::java_number::float_to_string;
use serde_json::{Map, Value};

/// An ArithmeticException's message.
pub type Arith = String;

/// What `/compute` and context number provider evaluation need from the game.
pub trait ComputeHost: CommandHost {
    /// A registered provider or predicate definition by registry id and element id.
    fn provider_file(&self, registry: &str, id: &str) -> Option<Value>;
    /// `BlockPosArgument.getLoadedBlockPos` for `name`.
    fn block_pos_arg(&self, ctx: &Context, name: &str) -> R<[i32; 3]>;
    /// Resolves `computeTarget`, failing with `argument.entity.toomany` if more than one matches.
    fn validate_target_arg(&mut self, ctx: &Context, name: &str) -> R<()>;
    /// Evaluates an `environment_attribute` float provider at the command source's position.
    fn environment_float(&self, v: &Value) -> f32;
    /// `Level.random.nextInt(bound)`.
    fn random_next_int_bound(&mut self, bound: i32) -> i32;
    /// `Level.random.nextFloat()`.
    fn random_next_float(&mut self) -> f32;
    /// Tests a `match_block` / `block_state_property` condition against the block at `pos`.
    fn block_matches_condition(&self, pos: [i32; 3], cond: &Map<String, Value>) -> bool;
    /// Fallback loot condition check for conditions handled outside the core combinators.
    fn fallback_condition_holds(&mut self, cond: &Value) -> bool;
}

/// A provider argument: its registry id (`None` when inline) and value.
pub fn provider_arg(
    host: &dyn ComputeHost,
    ctx: &Context,
    registry: &str,
) -> R<(Option<String>, Value)> {
    let raw = match ctx.get("provider") {
        Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
        _ => return Err(host.error("command.failed", &[])),
    };
    let first = raw.trim_start().chars().next().unwrap_or(' ');
    if first == '{' || first == '[' || first == '-' || first.is_ascii_digit() || first == '"' {
        let (tag, _) = horizon_core::nbt::parse_snbt(&raw)
            .map_err(|e| host.error("argument.nbt.invalid", &[&e]))?;
        return Ok((None, horizon_client::scoreboard::tag_to_json(&tag)));
    }
    let id = if raw.contains(':') {
        raw
    } else {
        format!("minecraft:{raw}")
    };
    let value = host
        .provider_file(registry, &id)
        .ok_or_else(|| host.error("argument.resource_or_id.no_such_element", &[&id, &registry]))?;
    Ok((Some(id), value))
}

/// `ComputeCommand.computeAsInt` / `computeAsFloat`.
pub fn compute(host: &mut dyn ComputeHost, ctx: &Context) -> R<i32> {
    let integer = ctx.literals.iter().any(|l| l == "integer");
    let registry = if integer {
        "minecraft:context_int_provider"
    } else {
        "minecraft:context_float_provider"
    };
    let (id, provider) = provider_arg(host, ctx, registry)?;
    let block = if ctx.literals.iter().any(|l| l == "block") && ctx.get("computePos").is_some() {
        Some(host.block_pos_arg(ctx, "computePos")?)
    } else {
        None
    };
    if ctx.get("computeTarget").is_some() {
        host.validate_target_arg(ctx, "computeTarget")?;
    }
    let invalid = |value: String| -> CommandError {
        match &id {
            Some(id) => CommandError::new(Text::translate(
                "commands.compute.result.named.invalid",
                &[Text::literal(id.clone()), Text::literal(value)],
            )),
            None => CommandError::new(Text::translate(
                "commands.compute.result.unnamed.invalid",
                &[Text::literal(value)],
            )),
        }
    };
    let exact = |result: i32| match &id {
        Some(id) => Text::translate(
            "commands.compute.result.named.exact",
            &[Text::literal(id.clone()), Text::literal(result.to_string())],
        ),
        None => Text::translate(
            "commands.compute.result.unnamed.exact",
            &[Text::literal(result.to_string())],
        ),
    };
    if integer {
        let result = provider_int(host, &provider, block, 0).map_err(invalid)?;
        host.feedback(exact(result));
        return Ok(result);
    }
    let scale = match ctx.get("scale") {
        Some(Arg::Float(s)) => *s,
        _ => 1.0,
    };
    let original = provider_float(host, &provider, block, 0).map_err(invalid)?;
    if !original.is_finite() {
        return Err(invalid(float_to_string(original)));
    }
    // Mth.floor(original * scale)
    let result = (original * scale).floor() as i32;
    if result as f32 == original {
        host.feedback(exact(result));
    } else {
        let original_text = Text::literal(float_to_string(original));
        let message = match &id {
            Some(id) => Text::translate(
                "commands.compute.result.named.rounded",
                &[
                    Text::literal(id.clone()),
                    original_text,
                    Text::literal(result.to_string()),
                ],
            ),
            None => Text::translate(
                "commands.compute.result.unnamed.rounded",
                &[original_text, Text::literal(result.to_string())],
            ),
        };
        host.feedback(message);
    }
    Ok(result)
}

/// `ContextIntProvider.getIntUnsafe`.
pub fn provider_int(
    host: &mut dyn ComputeHost,
    v: &Value,
    block: Option<[i32; 3]>,
    depth: u32,
) -> Result<i32, Arith> {
    if depth > 64 {
        return Ok(0);
    }
    let d = depth + 1;
    match v {
        Value::Number(n) => Ok(n
            .as_i64()
            .map_or_else(|| n.as_f64().unwrap_or(0.0) as i32, |i| i as i32)),
        Value::Bool(b) => Ok(i32::from(*b)),
        Value::String(id) => match host.provider_file("minecraft:context_int_provider", id) {
            Some(def) => provider_int(host, &def, block, d),
            None => Ok(0),
        },
        Value::Object(o) => {
            let ty = o
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start_matches("minecraft:")
                .to_owned();
            let inputs = |h: &mut dyn ComputeHost| -> Result<Vec<i32>, Arith> {
                let list: Vec<Value> = match o.get("inputs") {
                    Some(Value::Array(a)) => a.clone(),
                    Some(other) => vec![other.clone()],
                    None => Vec::new(),
                };
                list.iter().map(|x| provider_int(h, x, block, d)).collect()
            };
            let field = |h: &mut dyn ComputeHost, k: &str| -> Result<i32, Arith> {
                match o.get(k) {
                    Some(x) => provider_int(h, x, block, d),
                    None => Ok(0),
                }
            };
            let overflow = || "integer overflow".to_owned();
            let long_to_int = |v: i64| -> Result<i32, Arith> {
                i32::try_from(v).map_err(|_| format!("Value {v} can't be safely converted to int"))
            };
            Ok(match ty.as_str() {
                "constant" => field(host, "value")?,
                "add" => long_to_int(inputs(host)?.iter().map(|&x| i64::from(x)).sum())?,
                "mul" => long_to_int(
                    inputs(host)?
                        .iter()
                        .fold(1i64, |a, &x| a.wrapping_mul(i64::from(x))),
                )?,
                "avg" => {
                    let xs = inputs(host)?;
                    if xs.is_empty() {
                        return Err("/ by zero".into());
                    }
                    let sum: i64 = xs.iter().map(|&x| i64::from(x)).sum();
                    long_to_int(sum / xs.len() as i64)?
                }
                "max" => inputs(host)?.into_iter().fold(i32::MIN, i32::max),
                "min" => inputs(host)?.into_iter().fold(i32::MAX, i32::min),
                "sub" => {
                    let (a, b) = (field(host, "left")?, field(host, "right")?);
                    a.checked_sub(b).ok_or_else(overflow)?
                }
                "div" | "mod" | "floor_div" | "floor_mod" => {
                    let (a, b) = (field(host, "left")?, field(host, "right")?);
                    if b == 0 {
                        return Err("/ by zero".into());
                    }
                    match ty.as_str() {
                        "div" => a.wrapping_div(b),
                        "mod" => a.wrapping_rem(b),
                        "floor_mod" => {
                            a.rem_euclid(b) + if b < 0 && a.rem_euclid(b) != 0 { b } else { 0 }
                        }
                        _ => {
                            if a == i32::MIN && b == -1 {
                                return Err(overflow());
                            }
                            a.div_euclid(b) - if b < 0 && a.rem_euclid(b) != 0 { 1 } else { 0 }
                        }
                    }
                }
                "pow" => {
                    let (base, exp) = (field(host, "base")?, field(host, "exponent")?);
                    if base == 0 && exp == 0 {
                        return Err("Result of 0 to the power of 0 is undefined".into());
                    }
                    if exp < 0 {
                        return Err("Negative exponent".into());
                    }
                    base.checked_pow(exp as u32).ok_or_else(overflow)?
                }
                // Math.absExact's message.
                "abs" => field(host, "input")?.checked_abs().ok_or_else(|| {
                    "Overflow to represent absolute value of Integer.MIN_VALUE".to_owned()
                })?,
                "negate" => field(host, "input")?.checked_neg().ok_or_else(overflow)?,
                "from_float" => {
                    let f = match o.get("input") {
                        Some(x) => provider_float(host, x, block, d)?,
                        None => 0.0,
                    };
                    if !f.is_finite() {
                        return Err(format!(
                            "Value {} can't be safely converted to int",
                            float_to_string(f)
                        ));
                    }
                    long_to_int(f as i64)?
                }
                "uniform" => {
                    let (lo, hi) = (field(host, "min")?, field(host, "max")?);
                    if lo >= hi {
                        lo
                    } else {
                        host.random_next_int_bound(hi - lo + 1) + lo
                    }
                }
                "binomial" => {
                    let n = field(host, "n")?;
                    let p = match o.get("p") {
                        Some(x) => provider_float(host, x, block, d)?,
                        None => 0.0,
                    };
                    // `ContextFloatProvider.getFloatOrThrow`: a non-finite
                    // probability is an ArithmeticException, which
                    // `ComputeCommand.computeAsInt` reports.
                    if !p.is_finite() {
                        return Err(format!("Invalid value: {}", float_to_string(p)));
                    }
                    (0..n.max(0))
                        .filter(|_| host.random_next_float() < p)
                        .count() as i32
                }
                "conditional" | "number_dispatcher" | "weighted_list" => {
                    match provider_select(host, o, block, d)? {
                        Some(x) => provider_int(host, &x, block, d)?,
                        None => 0,
                    }
                }
                _ => 0,
            })
        }
        _ => Ok(0),
    }
}

/// `ContextFloatProvider.getFloatUnsafe`.
pub fn provider_float(
    host: &mut dyn ComputeHost,
    v: &Value,
    block: Option<[i32; 3]>,
    depth: u32,
) -> Result<f32, Arith> {
    if depth > 64 {
        return Ok(0.0);
    }
    let d = depth + 1;
    match v {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0) as f32),
        Value::String(id) => match host.provider_file("minecraft:context_float_provider", id) {
            Some(def) => provider_float(host, &def, block, d),
            None => Ok(0.0),
        },
        Value::Object(o) => {
            let ty = o
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start_matches("minecraft:")
                .to_owned();
            let inputs = |h: &mut dyn ComputeHost| -> Result<Vec<f32>, Arith> {
                let list: Vec<Value> = match o.get("inputs") {
                    Some(Value::Array(a)) => a.clone(),
                    Some(other) => vec![other.clone()],
                    None => Vec::new(),
                };
                list.iter()
                    .map(|x| provider_float(h, x, block, d))
                    .collect()
            };
            let field = |h: &mut dyn ComputeHost, k: &str| -> Result<f32, Arith> {
                match o.get(k) {
                    Some(x) => provider_float(h, x, block, d),
                    None => Ok(0.0),
                }
            };
            Ok(match ty.as_str() {
                "constant" => field(host, "value")?,
                // LootContextSources keeps the source position as ORIGIN
                // even for `compute block` and `compute entity`.
                "environment_attribute" => host.environment_float(v),
                "add" => inputs(host)?.iter().fold(0.0f32, |a, &x| a + x),
                "mul" => inputs(host)?.iter().fold(1.0f32, |a, &x| a * x),
                "avg" => {
                    let xs = inputs(host)?;
                    xs.iter().fold(0.0f32, |a, &x| a + x) / xs.len() as f32
                }
                "length" => inputs(host)?.iter().fold(0.0f32, |a, &x| a + x * x).sqrt(),
                "max" => inputs(host)?.into_iter().fold(-f32::MAX, f32::max),
                "min" => inputs(host)?.into_iter().fold(f32::MAX, f32::min),
                "sub" => field(host, "left")? - field(host, "right")?,
                "div" => field(host, "left")? / field(host, "right")?,
                "mod" => {
                    let right = field(host, "right")?;
                    if right == 0.0 {
                        f32::NAN
                    } else {
                        field(host, "left")? % right
                    }
                }
                "pow" => {
                    let (base, exp) = (field(host, "base")?, field(host, "exponent")?);
                    if base == 0.0 && exp == 0.0 {
                        f32::NAN
                    } else {
                        f64::from(base).powf(f64::from(exp)) as f32
                    }
                }
                "abs" => field(host, "input")?.abs(),
                "negate" => -field(host, "input")?,
                "floor" => field(host, "input")?.floor(),
                // Mth.ceil returns an int.
                "ceil" => field(host, "input")?.ceil() as i32 as f32,
                "round" => horizon_core::jmath::round_f32(field(host, "input")?) as f32,
                "truncate" => field(host, "input")?.trunc(),
                "sqrt" => field(host, "input")?.sqrt(),
                "sin" => horizon_core::geometry::trig::sin(f64::from(field(host, "input")?)),
                "cos" => horizon_core::geometry::trig::cos(f64::from(field(host, "input")?)),
                "from_int" => match o.get("input") {
                    Some(x) => provider_int(host, x, block, d)? as f32,
                    None => 0.0,
                },
                "uniform" => {
                    let (lo, hi) = (field(host, "min")?, field(host, "max")?);
                    if lo >= hi {
                        lo
                    } else {
                        host.random_next_float() * (hi - lo) + lo
                    }
                }
                "conditional" | "number_dispatcher" | "weighted_list" => {
                    match provider_select(host, o, block, d)? {
                        Some(x) => provider_float(host, &x, block, d)?,
                        None => 0.0,
                    }
                }
                _ => 0.0,
            })
        }
        _ => Ok(0.0),
    }
}

/// The branch a conditional, dispatcher or weighted list provider picks.
///
/// `depth` is the calling provider's, so a condition that reads a provider
/// keeps counting levels (`provider_float`'s guard).
fn provider_select(
    host: &mut dyn ComputeHost,
    o: &Map<String, Value>,
    block: Option<[i32; 3]>,
    depth: u32,
) -> Result<Option<Value>, Arith> {
    match o
        .get("type")
        .and_then(Value::as_str)
        .map(|t| t.trim_start_matches("minecraft:"))
    {
        Some("conditional") => {
            let holds = o
                .get("condition")
                .is_some_and(|x| compute_condition(host, x, block, depth));
            Ok(if holds {
                o.get("on_true").cloned()
            } else {
                Some(o.get("on_false").cloned().unwrap_or(Value::from(0)))
            })
        }
        Some("number_dispatcher") => {
            for case in o
                .get("cases")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if case
                    .get("condition")
                    .is_some_and(|x| compute_condition(host, x, block, depth))
                {
                    return Ok(case.get("value").cloned());
                }
            }
            Ok(Some(o.get("default").cloned().unwrap_or(Value::from(0))))
        }
        _ => {
            // WeightedList.getRandomOrThrow.
            let list: Vec<(Value, i32)> = o
                .get("distribution")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|e| {
                    (
                        e.get("data").cloned().unwrap_or(Value::Null),
                        e.get("weight").and_then(Value::as_i64).unwrap_or(1) as i32,
                    )
                })
                .collect();
            let total: i32 = list.iter().map(|(_, w)| *w).sum();
            if total <= 0 {
                return Ok(None);
            }
            let mut pick = host.random_next_int_bound(total);
            for (v, w) in list {
                pick -= w;
                if pick < 0 {
                    return Ok(Some(v));
                }
            }
            Ok(None)
        }
    }
}

/// A loot condition in the compute context: references, the logical
/// combinators and `match_block` on the context's block state.
///
/// `depth` is the calling provider's: a `random_chance` chance continues
/// from it instead of starting over.
fn compute_condition(
    host: &mut dyn ComputeHost,
    cond: &Value,
    block: Option<[i32; 3]>,
    depth: u32,
) -> bool {
    let Some(_level) = horizon_world::loot::nesting::enter() else {
        return false;
    };
    match cond {
        Value::String(id) => match host.provider_file("minecraft:predicate", id) {
            Some(def) => horizon_world::loot::nesting::follow("predicate", id)
                .is_some_and(|_active| compute_condition(host, &def, block, depth)),
            None => false,
        },
        Value::Array(list) => list
            .iter()
            .all(|x| compute_condition(host, x, block, depth)),
        Value::Object(o) => {
            let ty = o
                .get("type")
                .or_else(|| o.get("condition"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start_matches("minecraft:");
            match ty {
                "inverted" => !o
                    .get("term")
                    .is_some_and(|x| compute_condition(host, x, block, depth)),
                "all_of" => o
                    .get("terms")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .all(|x| compute_condition(host, x, block, depth)),
                "any_of" => o
                    .get("terms")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|x| compute_condition(host, x, block, depth)),
                "match_block" | "block_state_property" => {
                    let Some(p) = block else {
                        return false;
                    };
                    host.block_matches_condition(p, o)
                }
                "random_chance" => {
                    // `ContextFloatProvider.getFloat`: the chance is a
                    // provider, and an exception or a non-finite value
                    // reads as 0 (so the draw always fails).
                    let chance = o.get("chance").map_or(0.0, |v| {
                        provider_float(host, v, block, depth).unwrap_or(0.0)
                    });
                    let chance = if chance.is_finite() { chance } else { 0.0 };
                    host.random_next_float() < chance
                }
                _ => host.fallback_condition_holds(cond),
            }
        }
        _ => false,
    }
}
