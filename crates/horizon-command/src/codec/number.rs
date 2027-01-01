//! Context number providers. Typed holders carry their own numeric type, so
//! a float attribute inside `from_float` can supply an int, but a bare one
//! inside an int sum cannot.
use super::super::args::parse_nbt_path;
use super::{
    Compound, Reader, Registries, Tag, as_string, dispatched_type, either, get,
    identifier_read_error, is_number, no_key, not_list, parse_identifier, require,
};

/// DataFixerUpper keeps partial results from lists and optional fields.
/// Only a complete failure tries the other (literal number) alternative.
enum Problem {
    Invalid(String),
    Partial(String),
}

impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self::Invalid(message)
    }
}

impl Problem {
    fn message(self) -> String {
        match self {
            Self::Invalid(e) | Self::Partial(e) => e,
        }
    }
    fn partial(self) -> Self {
        Self::Partial(self.message())
    }
}

pub(super) fn decode(t: &Tag, int: bool, reg: &Registries) -> Result<(), String> {
    provider(t, int, reg).map_err(Problem::message)
}

pub(super) fn operand(t: Option<&Tag>, int: bool, reg: &Registries) -> Result<(), String> {
    holder(t, int, reg).map_err(Problem::message)
}

pub(super) fn range(t: Option<&Tag>, int: bool, reg: &Registries) -> Result<(), String> {
    match t {
        Some(range @ Tag::Compound(_)) if range.get("type").is_none() => {
            operand(range.get("min"), int, reg)?;
            operand(range.get("max"), int, reg)
        }
        other => operand(other, int, reg),
    }
}

/// A string is a registry reference. Pack binding checks the named definition.
fn holder(t: Option<&Tag>, int: bool, reg: &Registries) -> Result<(), Problem> {
    match t {
        None | Some(Tag::String(_)) => Ok(()),
        Some(t) => provider(t, int, reg),
    }
}

fn provider(t: &Tag, int: bool, reg: &Registries) -> Result<(), Problem> {
    if is_number(t) {
        return Ok(());
    }
    let ty = if int {
        "minecraft:context_int_provider_type"
    } else {
        "minecraft:context_float_provider_type"
    };
    dispatched_type(t, reg, ty)
        .map_err(Problem::Invalid)
        .and_then(|(id, map)| provider_fields(&id, map, t, int, reg))
        .map_err(|error| match error {
            Problem::Invalid(e) => Problem::Invalid(either("Not a number".into(), e)),
            partial => partial,
        })
}

fn condition(t: Option<&Tag>, reg: &Registries) -> Result<(), String> {
    if let Some(c @ Tag::Compound(_)) = t {
        super::decode("minecraft:predicate", c, reg)?;
    }
    Ok(())
}

/// `NbtPath.CODEC`: the path up to a space, as the command argument reads it.
fn stored_path(map: &Compound, t: &Tag) -> Result<(), String> {
    let raw = get(map, "path").ok_or_else(|| no_key("path", t))?;
    let path = as_string(raw).ok_or_else(|| "Not a string".to_owned())?;
    parse_nbt_path(&mut Reader::new(&path))
        .map_err(|e| format!("Failed to parse path {path}: {}", e.with_context().plain()))
}

/// `StoredNumberAccess`'s `storage`, an `Identifier.CODEC`.
fn storage_id(map: &Compound, t: &Tag) -> Result<(), String> {
    let raw = get(map, "storage").ok_or_else(|| no_key("storage", t))?;
    let name = as_string(raw).ok_or_else(|| "Not a string".to_owned())?;
    parse_identifier(&name)
        .map(drop)
        .ok_or_else(|| identifier_read_error(&name))
}

/// Required fields in DFU's error order (the reverse of the record's).
fn provider_fields(
    id: &str,
    map: &Compound,
    t: &Tag,
    int: bool,
    reg: &Registries,
) -> Result<(), Problem> {
    let child = |key: &str, int| holder(get(map, key), int, reg);
    let pair = |first: &str, a, second: &str, b| {
        require(map, t, &[first, second])?;
        child(first, a)?;
        child(second, b)
    };
    let kind = id.strip_prefix("minecraft:").unwrap_or(id);
    match kind {
        "environment_attribute" => {
            let raw = get(map, "attribute").ok_or_else(|| no_key("attribute", t))?;
            let name = as_string(raw).ok_or_else(|| "Not a string".to_owned())?;
            let id = parse_identifier(&name).ok_or_else(|| identifier_read_error(&name))?;
            horizon_world::loot::number_math::number_attribute(&id, int)?;
        }
        "uniform" => pair("max", int, "min", int)?,
        "constant" => require(map, t, &["value"])?,
        "binomial" => pair("p", false, "n", true)?,
        "sub" | "div" | "mod" | "floor_div" | "floor_mod" => pair("right", int, "left", int)?,
        "pow" => pair("exponent", int, "base", int)?,
        "abs" | "negate" | "from_float" | "from_int" | "floor" | "ceil" | "round" | "sqrt"
        | "sin" | "cos" | "truncate" => {
            require(map, t, &["input"])?;
            child(
                "input",
                match kind {
                    "from_float" => false,
                    "from_int" => true,
                    _ => int,
                },
            )?;
        }
        "add" | "mul" | "avg" | "max" | "min" | "length" => {
            let inputs = get(map, "inputs").ok_or_else(|| no_key("inputs", t))?;
            if let Tag::List(list) = inputs {
                list_values(list, |entry| holder(Some(entry), int, reg), false)?;
            } else {
                // HolderSetCodec also accepts a single value in place of the list.
                child("inputs", int).map_err(|e| {
                    Problem::Invalid(either(
                        "Not a string".into(),
                        either(not_list(inputs), e.message()),
                    ))
                })?;
            }
        }
        "conditional" => {
            require(map, t, &["on_true", "condition"])?;
            child("on_false", int).map_err(Problem::partial)?;
            child("on_true", int)?;
            condition(get(map, "condition"), reg)?;
        }
        "number_dispatcher" => {
            require(map, t, &["cases"])?;
            child("default", int).map_err(Problem::partial)?;
            if let Some(Tag::List(cases)) = get(map, "cases") {
                list_values(
                    cases,
                    |case| {
                        condition(case.get("condition"), reg)?;
                        holder(case.get("value"), int, reg)
                    },
                    false,
                )?;
            }
        }
        "weighted_list" => {
            require(map, t, &["distribution"])?;
            if let Some(Tag::List(entries)) = get(map, "distribution") {
                list_values(entries, |entry| holder(entry.get("data"), int, reg), true)?;
            }
        }
        "enchantment_level" => require(map, t, &["amount"])?,
        "score" | "storage" => {
            if kind == "score" {
                require(map, t, &["score", "target"])?;
            } else {
                let errors: Vec<_> = [stored_path(map, t), storage_id(map, t)]
                    .into_iter()
                    .filter_map(Result::err)
                    .collect();
                if !errors.is_empty() {
                    return Err(errors.join("; ").into());
                }
            }
            child("fallback", int).map_err(Problem::partial)?;
        }
        _ => {}
    }
    Ok(())
}

fn list_values(
    items: &[Tag],
    check: impl Fn(&Tag) -> Result<(), Problem>,
    weighted: bool,
) -> Result<(), Problem> {
    let mut errors = Vec::new();
    let mut has_weight = false;
    for item in items {
        match check(item) {
            Ok(()) => has_weight |= !matches!(item.get("weight"), Some(Tag::Int(0))),
            Err(problem) => errors.push(problem.message()),
        }
    }
    if errors.is_empty() {
        return Ok(());
    }
    if weighted && !has_weight {
        errors
            .push("Weighted list must contain at least one entry with non-zero weight".to_owned());
        return Err(Problem::Invalid(errors.join("; ")));
    }
    Err(Problem::Partial(errors.join("; ")))
}
