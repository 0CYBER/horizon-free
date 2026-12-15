//! Intern the borrowed outline geometry as the client builds its block facts.
use serde_json::{Value, value::RawValue};
use std::{
    collections::{HashMap, hash_map::Entry as MapEntry},
    hash::{Hash, Hasher},
    sync::Arc,
};

// Match Value::to_string identity without serializing: integer/float spelling is
// distinct, as is the sign of floating zero. Object keys are already sorted by Value.
struct ShapeKey(Value);
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            a == b && a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ak, av), (bk, bv))| ak == bk && same(av, bv))
        }
        _ => a == b,
    }
}
impl PartialEq for ShapeKey {
    fn eq(&self, other: &Self) -> bool {
        same(&self.0, &other.0)
    }
}
impl Eq for ShapeKey {}
fn shape_hash<H: Hasher>(v: &Value, h: &mut H) {
    std::mem::discriminant(v).hash(h);
    match v {
        Value::Null => {}
        Value::Bool(b) => b.hash(h),
        Value::String(s) => s.hash(h),
        Value::Number(n) => {
            n.is_f64().hash(h);
            n.hash(h);
            n.as_f64().map(f64::to_bits).hash(h);
        }
        Value::Array(a) => {
            a.len().hash(h);
            for v in a {
                shape_hash(v, h);
            }
        }
        Value::Object(o) => {
            o.len().hash(h);
            for (k, v) in o {
                k.hash(h);
                shape_hash(v, h);
            }
        }
    }
}
impl Hash for ShapeKey {
    fn hash<H: Hasher>(&self, h: &mut H) {
        shape_hash(&self.0, h);
    }
}
#[derive(Default)]
pub(super) struct Shapes<'a> {
    raw: HashMap<&'a str, usize>,
    canonical: HashMap<ShapeKey, usize>,
    values: Vec<Arc<[[f64; 6]]>>,
}
impl<'a> Shapes<'a> {
    pub fn intern(
        &mut self,
        raw: Option<&'a RawValue>,
        fallback: impl FnOnce() -> Vec<[f64; 6]>,
    ) -> crate::Result<Arc<[[f64; 6]]>> {
        let Some(raw) = raw else {
            return Ok(fallback().into());
        };
        if let Some(&id) = self.raw.get(raw.get()) {
            return Ok(self.values[id].clone());
        }
        let value: Value = serde_json::from_str(raw.get())?;
        if !value.is_array() {
            return Ok(fallback().into());
        }
        let id = match self.canonical.entry(ShapeKey(value)) {
            MapEntry::Occupied(entry) => *entry.get(),
            MapEntry::Vacant(entry) => {
                let shape = entry
                    .key()
                    .0
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|b| {
                        let b = b.as_array()?;
                        Some(std::array::from_fn(|i| {
                            b.get(i).and_then(Value::as_f64).unwrap_or(0.0)
                        }))
                    })
                    .collect::<Arc<[[f64; 6]]>>();
                let id = self.values.len();
                self.values.push(shape);
                entry.insert(id);
                id
            }
        };
        self.raw.insert(raw.get(), id);
        Ok(self.values[id].clone())
    }
}

#[cfg(test)]
#[path = "decode_tests.rs"]
mod tests;
