//! `/compute` (ComputeCommand): context number providers
//! (`context_int_provider`, `context_float_provider`) evaluated in a loot
//! context of the source, optionally with a block or a target entity.
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::{command::CommandError, text::Text};
use horizon_core::java_number::float_to_string;
use horizon_core::random::RandomSource;
use serde_json::Value;

/// The loot context parameters of `LootContextSources`.
#[derive(Clone, Copy, Default)]
pub(in crate::game) struct ComputeContext {
    /// `BLOCK_STATE` (`compute block <pos>`).
    pub block: Option<[i32; 3]>,
    /// `TARGET_ENTITY` (`compute entity <target>`).
    pub target: Option<Target>,
}

/// An ArithmeticException's message.
type Arith = String;

impl Game<'_> {
    /// A provider argument: its registry id (None when inline) and value.
    pub(in crate::game) fn provider_arg(
        &self,
        ctx: &Context,
        registry: &str,
    ) -> R<(Option<String>, Value)> {
        let raw = match ctx.get("provider") {
            Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
            _ => return Err(err("command.failed", &[])),
        };
        let first = raw.trim_start().chars().next().unwrap_or(' ');
        if first == '{' || first == '[' || first == '-' || first.is_ascii_digit() || first == '"' {
            let (tag, _) = horizon_core::nbt::parse_snbt(&raw)
                .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
            return Ok((None, horizon_client::scoreboard::tag_to_json(&tag)));
        }
        let id = if raw.contains(':') {
            raw
        } else {
            format!("minecraft:{raw}")
        };
        let value = self
            .provider_file(registry, &id)
            .ok_or_else(|| err("argument.resource_or_id.no_such_element", &[&id, &registry]))?;
        Ok((Some(id), value))
    }
    /// A registered provider's definition.
    fn provider_file(&self, registry: &str, id: &str) -> Option<Value> {
        let id = horizon_client::command::args::normalized(id);
        match registry {
            "minecraft:predicate" => self.fns.store.predicates.get(id.as_ref()),
            _ => self.context_registry(registry)?.get(id.as_ref()),
        }
        .cloned()
    }
    /// The compute context the command's source literal selects.
    pub(in crate::game) fn compute_context(&mut self, ctx: &Context) -> R<ComputeContext> {
        let mut c = ComputeContext::default();
        if ctx.literals.iter().any(|l| l == "block") && ctx.get("computePos").is_some() {
            c.block = Some(self.block_pos_arg(ctx, "computePos")?);
        }
        if ctx.get("computeTarget").is_some() {
            let t = self.entities(ctx, "computeTarget", false)?;
            if t.len() > 1 {
                return Err(err("argument.entity.toomany", &[]));
            }
            c.target = t.first().copied();
        }
        Ok(c)
    }
    /// `ComputeCommand.computeAsInt` / `computeAsFloat`.
    pub(super) fn cmd_compute(&mut self, ctx: &Context) -> R<i32> {
        let integer = ctx.literals.iter().any(|l| l == "integer");
        let registry = if integer {
            "minecraft:context_int_provider"
        } else {
            "minecraft:context_float_provider"
        };
        let (id, provider) = self.provider_arg(ctx, registry)?;
        let c = self.compute_context(ctx)?;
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
            let result = self.provider_int(&provider, &c, 0).map_err(invalid)?;
            self.feedback(exact(result));
            return Ok(result);
        }
        let scale = match ctx.get("scale") {
            Some(Arg::Float(s)) => *s,
            _ => 1.0,
        };
        let original = self.provider_float(&provider, &c, 0).map_err(invalid)?;
        if !original.is_finite() {
            return Err(invalid(float_to_string(original)));
        }
        // Mth.floor(original * scale)
        let result = (original * scale).floor() as i32;
        if result as f32 == original {
            self.feedback(exact(result));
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
            self.feedback(message);
        }
        Ok(result)
    }

    // ---- evaluation ---------------------------------------------------------------

    /// `ContextIntProvider.getIntUnsafe`.
    pub(in crate::game) fn provider_int(
        &mut self,
        v: &Value,
        c: &ComputeContext,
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
            Value::String(id) => match self.provider_file("minecraft:context_int_provider", id) {
                Some(def) => self.provider_int(&def, c, d),
                None => Ok(0),
            },
            Value::Object(o) => {
                let ty = o
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches("minecraft:")
                    .to_owned();
                let inputs = |g: &mut Self| -> Result<Vec<i32>, Arith> {
                    let list: Vec<Value> = match o.get("inputs") {
                        Some(Value::Array(a)) => a.clone(),
                        Some(other) => vec![other.clone()],
                        None => Vec::new(),
                    };
                    list.iter().map(|x| g.provider_int(x, c, d)).collect()
                };
                let field = |g: &mut Self, k: &str| -> Result<i32, Arith> {
                    match o.get(k) {
                        Some(x) => g.provider_int(x, c, d),
                        None => Ok(0),
                    }
                };
                let overflow = || "integer overflow".to_owned();
                let long_to_int = |v: i64| -> Result<i32, Arith> {
                    i32::try_from(v)
                        .map_err(|_| format!("Value {v} can't be safely converted to int"))
                };
                Ok(match ty.as_str() {
                    "constant" => field(self, "value")?,
                    "add" => long_to_int(inputs(self)?.iter().map(|&x| i64::from(x)).sum())?,
                    "mul" => long_to_int(
                        inputs(self)?
                            .iter()
                            .fold(1i64, |a, &x| a.wrapping_mul(i64::from(x))),
                    )?,
                    "avg" => {
                        let xs = inputs(self)?;
                        if xs.is_empty() {
                            return Err("/ by zero".into());
                        }
                        let sum: i64 = xs.iter().map(|&x| i64::from(x)).sum();
                        long_to_int(sum / xs.len() as i64)?
                    }
                    "max" => inputs(self)?.into_iter().fold(i32::MIN, i32::max),
                    "min" => inputs(self)?.into_iter().fold(i32::MAX, i32::min),
                    "sub" => {
                        let (a, b) = (field(self, "left")?, field(self, "right")?);
                        a.checked_sub(b).ok_or_else(overflow)?
                    }
                    "div" | "mod" | "floor_div" | "floor_mod" => {
                        let (a, b) = (field(self, "left")?, field(self, "right")?);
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
                        let (base, exp) = (field(self, "base")?, field(self, "exponent")?);
                        if base == 0 && exp == 0 {
                            return Err("Result of 0 to the power of 0 is undefined".into());
                        }
                        if exp < 0 {
                            return Err("Negative exponent".into());
                        }
                        base.checked_pow(exp as u32).ok_or_else(overflow)?
                    }
                    // Math.absExact's message.
                    "abs" => field(self, "input")?.checked_abs().ok_or_else(|| {
                        "Overflow to represent absolute value of Integer.MIN_VALUE".to_owned()
                    })?,
                    "negate" => field(self, "input")?.checked_neg().ok_or_else(overflow)?,
                    "from_float" => {
                        let f = match o.get("input") {
                            Some(x) => self.provider_float(x, c, d)?,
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
                        let (lo, hi) = (field(self, "min")?, field(self, "max")?);
                        if lo >= hi {
                            lo
                        } else {
                            self.world.random.next_int_bound(hi - lo + 1).unwrap_or(0) + lo
                        }
                    }
                    "binomial" => {
                        let n = field(self, "n")?;
                        let p = match o.get("p") {
                            Some(x) => self.provider_float(x, c, d)?,
                            None => 0.0,
                        };
                        // `ContextFloatProvider.getFloatOrThrow`: a non-finite
                        // probability is an ArithmeticException, which
                        // `ComputeCommand.computeAsInt` reports.
                        if !p.is_finite() {
                            return Err(format!("Invalid value: {}", float_to_string(p)));
                        }
                        (0..n.max(0))
                            .filter(|_| self.world.random.next_float() < p)
                            .count() as i32
                    }
                    "conditional" | "number_dispatcher" | "weighted_list" => {
                        match self.provider_select(o, c, d)? {
                            Some(x) => self.provider_int(&x, c, d)?,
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
    pub(in crate::game) fn provider_float(
        &mut self,
        v: &Value,
        c: &ComputeContext,
        depth: u32,
    ) -> Result<f32, Arith> {
        if depth > 64 {
            return Ok(0.0);
        }
        let d = depth + 1;
        match v {
            Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0) as f32),
            Value::String(id) => match self.provider_file("minecraft:context_float_provider", id) {
                Some(def) => self.provider_float(&def, c, d),
                None => Ok(0.0),
            },
            Value::Object(o) => {
                let ty = o
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches("minecraft:")
                    .to_owned();
                let inputs = |g: &mut Self| -> Result<Vec<f32>, Arith> {
                    let list: Vec<Value> = match o.get("inputs") {
                        Some(Value::Array(a)) => a.clone(),
                        Some(other) => vec![other.clone()],
                        None => Vec::new(),
                    };
                    list.iter().map(|x| g.provider_float(x, c, d)).collect()
                };
                let field = |g: &mut Self, k: &str| -> Result<f32, Arith> {
                    match o.get(k) {
                        Some(x) => g.provider_float(x, c, d),
                        None => Ok(0.0),
                    }
                };
                Ok(match ty.as_str() {
                    "constant" => field(self, "value")?,
                    // LootContextSources keeps the source position as ORIGIN
                    // even for `compute block` and `compute entity`.
                    "environment_attribute" => horizon_world::loot::number_math::environment_float(
                        v,
                        Some(&self.hit_place(Some(self.source_position()))),
                    )
                    .unwrap_or(0.0),
                    "add" => inputs(self)?.iter().fold(0.0f32, |a, &x| a + x),
                    "mul" => inputs(self)?.iter().fold(1.0f32, |a, &x| a * x),
                    "avg" => {
                        let xs = inputs(self)?;
                        xs.iter().fold(0.0f32, |a, &x| a + x) / xs.len() as f32
                    }
                    "length" => inputs(self)?.iter().fold(0.0f32, |a, &x| a + x * x).sqrt(),
                    "max" => inputs(self)?.into_iter().fold(-f32::MAX, f32::max),
                    "min" => inputs(self)?.into_iter().fold(f32::MAX, f32::min),
                    "sub" => field(self, "left")? - field(self, "right")?,
                    "div" => field(self, "left")? / field(self, "right")?,
                    "mod" => {
                        let right = field(self, "right")?;
                        if right == 0.0 {
                            f32::NAN
                        } else {
                            field(self, "left")? % right
                        }
                    }
                    "pow" => {
                        let (base, exp) = (field(self, "base")?, field(self, "exponent")?);
                        if base == 0.0 && exp == 0.0 {
                            f32::NAN
                        } else {
                            f64::from(base).powf(f64::from(exp)) as f32
                        }
                    }
                    "abs" => field(self, "input")?.abs(),
                    "negate" => -field(self, "input")?,
                    "floor" => field(self, "input")?.floor(),
                    // Mth.ceil returns an int.
                    "ceil" => field(self, "input")?.ceil() as i32 as f32,
                    "round" => horizon_core::jmath::round_f32(field(self, "input")?) as f32,
                    "truncate" => field(self, "input")?.trunc(),
                    "sqrt" => field(self, "input")?.sqrt(),
                    "sin" => horizon_core::geometry::trig::sin(f64::from(field(self, "input")?)),
                    "cos" => horizon_core::geometry::trig::cos(f64::from(field(self, "input")?)),
                    "from_int" => match o.get("input") {
                        Some(x) => self.provider_int(x, c, d)? as f32,
                        None => 0.0,
                    },
                    "uniform" => {
                        let (lo, hi) = (field(self, "min")?, field(self, "max")?);
                        if lo >= hi {
                            lo
                        } else {
                            self.world.random.next_float() * (hi - lo) + lo
                        }
                    }
                    "conditional" | "number_dispatcher" | "weighted_list" => {
                        match self.provider_select(o, c, d)? {
                            Some(x) => self.provider_float(&x, c, d)?,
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
        &mut self,
        o: &serde_json::Map<String, Value>,
        c: &ComputeContext,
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
                    .is_some_and(|x| self.compute_condition(x, c, depth));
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
                        .is_some_and(|x| self.compute_condition(x, c, depth))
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
                let mut pick = self.world.random.next_int_bound(total).unwrap_or(0);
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
    fn compute_condition(&mut self, cond: &Value, c: &ComputeContext, depth: u32) -> bool {
        let Some(_level) = horizon_world::loot::nesting::enter() else {
            return false;
        };
        match cond {
            Value::String(id) => match self.provider_file("minecraft:predicate", id) {
                Some(def) => horizon_world::loot::nesting::follow("predicate", id)
                    .is_some_and(|_active| self.compute_condition(&def, c, depth)),
                None => false,
            },
            Value::Array(list) => list.iter().all(|x| self.compute_condition(x, c, depth)),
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
                        .is_some_and(|x| self.compute_condition(x, c, depth)),
                    "all_of" => o
                        .get("terms")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .all(|x| self.compute_condition(x, c, depth)),
                    "any_of" => o
                        .get("terms")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .any(|x| self.compute_condition(x, c, depth)),
                    "match_block" | "block_state_property" => {
                        let Some(p) = c.block else {
                            return false;
                        };
                        let state = self.world.block(p[0], p[1], p[2]);
                        let Some(s) = self.pack.assets.registry.state(state) else {
                            return false;
                        };
                        let name = s.name.to_string();
                        let blocks_ok = match o.get("blocks").or_else(|| o.get("block")) {
                            Some(Value::String(b)) => match b.strip_prefix('#') {
                                Some(tag) => self
                                    .res
                                    .items()
                                    .block_tags
                                    .get(tag.trim_start_matches("minecraft:"))
                                    .is_some_and(|set| {
                                        set.contains(&*name)
                                            || set.contains(name.trim_start_matches("minecraft:"))
                                    }),
                                None => *b == name,
                            },
                            Some(Value::Array(list)) => {
                                list.iter().any(|b| b.as_str() == Some(&name))
                            }
                            _ => true,
                        };
                        let props_ok = o
                            .get("state")
                            .or_else(|| o.get("properties"))
                            .and_then(Value::as_object)
                            .into_iter()
                            .flatten()
                            .all(|(k, v)| s.properties.get(k).map(String::as_str) == v.as_str());
                        blocks_ok && props_ok
                    }
                    "random_chance" => {
                        // `ContextFloatProvider.getFloat`: the chance is a
                        // provider, and an exception or a non-finite value
                        // reads as 0 (so the draw always fails).
                        let chance = o
                            .get("chance")
                            .map_or(0.0, |v| self.provider_float(v, c, depth).unwrap_or(0.0));
                        let chance = if chance.is_finite() { chance } else { 0.0 };
                        self.world.random.next_float() < chance
                    }
                    _ => {
                        let source = self.command_source.unwrap_or_else(|| self.player_source());
                        let view = source.entity.map(|t| self.command_entity_view(t, cond));
                        self.conditions_hold(cond, view.as_ref(), source.pos)
                    }
                }
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn published_predicates_and_nested_provider_shorthand_evaluate() {
        use crate::game::*;
        use horizon_assets::resource_source::{ResourceRoot, ResourceSource};
        use serde_json::json;
        use std::{path::PathBuf, sync::Arc, time::Instant};

        let root = PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let settings = Settings::default();
        let mut loaded = load_resources(
            ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let fixture = std::env::current_dir()
            .unwrap()
            .join("compute-owner-providers");
        for (registry, value) in [
            ("context_int_provider", json!(17)),
            ("context_float_provider", json!(2.5)),
        ] {
            let dir = fixture.join("data/minecraft").join(registry).join("nested");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("value.json"), value.to_string()).unwrap();
        }
        Arc::get_mut(&mut loaded.resources)
            .unwrap()
            .rest
            .get_mut()
            .unwrap()
            .providers = horizon_client::providers::Providers::load(&fixture);
        std::fs::remove_dir_all(&fixture).unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&ResourceSource::directory(root)),
            None,
        )
        .unwrap();
        game.fns.store.predicates.insert(
            "minecraft:nested/true".into(),
            json!({"condition": "minecraft:all_of", "terms": []}),
        );
        let context = ComputeContext::default();
        for id in ["nested/value", "minecraft:nested/value"] {
            assert_eq!(
                game.provider_int(
                    &json!({"type": "minecraft:add", "inputs": [id, 3]}),
                    &context,
                    0
                ),
                Ok(20),
            );
            assert_eq!(
                game.provider_float(
                    &json!({"type": "minecraft:add", "inputs": [id, 0.5]}),
                    &context,
                    0
                ),
                Ok(3.0),
            );
        }
        // A predicate that refers to itself is false, not an endless recursion.
        game.fns.store.predicates.insert(
            "minecraft:itself".into(),
            json!({"condition": "minecraft:any_of", "terms": ["minecraft:itself", "minecraft:itself"]}),
        );
        assert_eq!(
            game.provider_int(
                &json!({
                    "type": "minecraft:conditional", "condition": "minecraft:itself",
                    "on_true": 1, "on_false": -1
                }),
                &context,
                0,
            ),
            Ok(-1),
        );
        for predicate in ["nested/true", "minecraft:nested/true"] {
            assert_eq!(
                game.provider_int(
                    &json!({
                        "type": "minecraft:conditional", "condition": predicate,
                        "on_true": "nested/value", "on_false": -1
                    }),
                    &context,
                    0,
                ),
                Ok(17),
            );
            assert_eq!(
                game.provider_float(
                    &json!({
                        "type": "minecraft:number_dispatcher",
                        "cases": [{"condition": predicate, "value": "nested/value"}],
                        "default": -1
                    }),
                    &context,
                    0,
                ),
                Ok(2.5),
            );
        }
    }
}

#[cfg(test)]
#[path = "compute_condition_tests.rs"]
mod compute_condition_tests;
