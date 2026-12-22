use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, value::RawValue};
use std::{borrow::Cow, fmt, marker::PhantomData};

// RawValue skips numeric range and depth checks. A non-allocating validation pass
// keeps the original Value loader's JSON errors, even in overwritten/unused fields.
#[derive(Default)]
pub(super) struct Validate;
impl<'de> Container<'de> for Validate {}
impl<'de> Deserialize<'de> for Validate {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        container(d)
    }
}

trait Container<'de>: Default {
    fn map<A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
        while map.next_key::<serde::de::IgnoredAny>()?.is_some() {
            map.next_value::<Validate>()?;
        }
        Ok(Self::default())
    }
    fn seq<A: SeqAccess<'de>>(mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<Validate>()?.is_some() {}
        Ok(Self::default())
    }
}
struct ContainerVisitor<T>(PhantomData<T>);
impl<'de, T: Container<'de>> Visitor<'de> for ContainerVisitor<T> {
    type Value = T;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON facts")
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        T::map(map)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<T, A::Error> {
        T::seq(seq)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<T, E> {
        Ok(T::default())
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<T, E> {
        Ok(T::default())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<T, E> {
        Ok(T::default())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<T, E> {
        Ok(T::default())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<T, E> {
        Ok(T::default())
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<T, E> {
        Ok(T::default())
    }
}
fn container<'de, D: Deserializer<'de>, T: Container<'de>>(d: D) -> Result<T, D::Error> {
    d.deserialize_any(ContainerVisitor(PhantomData))
}
macro_rules! read_field {
    ($map:ident, typed) => {
        $map.next_value()?
    };
    ($map:ident, value($convert:expr)) => {
        ($convert)($map.next_value::<Value>()?)
    };
    ($map:ident, flag) => {
        $map.next_value::<Permissive<Flag>>()?.0.0
    };
    ($map:ident, num) => {
        $map.next_value::<Permissive<Num>>()?.0.0
    };
    ($map:ident, unit) => {
        $map.next_value::<Permissive<UnitNum>>()?.0.0
    };
    ($map:ident, unsigned) => {
        $map.next_value::<Permissive<Unsigned>>()?.0.0
    };
    ($map:ident, text) => {
        $map.next_value::<Text>()?.0
    };
    ($map:ident, optflag) => {
        $map.next_value::<Permissive<OptBool>>()?.0.0
    };
}
#[derive(Deserialize)]
#[serde(transparent)]
struct Key<'a>(#[serde(borrow)] Cow<'a, str>);

macro_rules! object {
    (@key $field:ident) => { stringify!($field) };
    (@key $field:ident $key:literal) => { $key };
    ($vis:vis $name:ident<$life:lifetime> {
        $($field:ident $(as $key:literal)?: $ty:ty = $default:expr => $kind:ident $(($convert:expr))?),* $(,)?
    }) => {
        $vis struct $name<$life> {
            $(pub $field: $ty,)*
        }
        impl Default for $name<'_> {
            fn default() -> Self { Self { $($field: $default,)* } }
        }
        impl<$life> Container<$life> for $name<$life> {
            fn map<A: MapAccess<$life>>(mut map: A) -> Result<Self, A::Error> {
                let mut result = Self::default();
                while let Some(Key(key)) = map.next_key()? {
                    match key.as_ref() {
                        $(object!(@key $field $($key)?) => {
                            result.$field = read_field!(map, $kind $(($convert))?);
                        })*
                        _ => { map.next_value::<Validate>()?; }
                    }
                }
                Ok(result)
            }
        }
        impl<$life> Deserialize<$life> for $name<$life> {
            fn deserialize<D: Deserializer<$life>>(d: D) -> Result<Self, D::Error> { container(d) }
        }
    };
}
// Scalar fields keep Value's permissive defaults (a wrong-typed value reads
// as the default instead of erroring, containers included) without building
// a Value tree per field: conversion happens in the visitor, and containers
// are drained through Validate so their errors still surface here.
trait Scalar: Default {
    fn from_bool(_: bool) -> Self {
        Self::default()
    }
    fn from_i64(_: i64) -> Self {
        Self::default()
    }
    fn from_u64(_: u64) -> Self {
        Self::default()
    }
    fn from_f64(_: f64) -> Self {
        Self::default()
    }
}
struct Permissive<T>(T);
impl<'de, T: Scalar> Deserialize<'de> for Permissive<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Scalar> Visitor<'de> for V<T> {
            type Value = Permissive<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON scalar")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(Permissive(T::from_bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(Permissive(T::from_i64(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(Permissive(T::from_u64(v)))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(Permissive(T::from_f64(v)))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(Permissive(T::default()))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Ok(Permissive(T::default()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Permissive(T::default()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Permissive(T::default()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<Validate>()?.is_some() {}
                Ok(Permissive(T::default()))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    map.next_value::<Validate>()?;
                }
                Ok(Permissive(T::default()))
            }
        }
        d.deserialize_any(V(PhantomData))
    }
}
#[derive(Default)]
struct Flag(bool);
impl Scalar for Flag {
    fn from_bool(v: bool) -> Self {
        Self(v)
    }
}
#[derive(Default)]
struct OptBool(Option<bool>);
impl Scalar for OptBool {
    fn from_bool(v: bool) -> Self {
        Self(Some(v))
    }
}
macro_rules! numeric {
    ($name:ident, $default:expr) => {
        struct $name(f64);
        impl Default for $name {
            fn default() -> Self {
                Self($default)
            }
        }
        impl Scalar for $name {
            fn from_i64(v: i64) -> Self {
                Self(v as f64)
            }
            fn from_u64(v: u64) -> Self {
                Self(v as f64)
            }
            fn from_f64(v: f64) -> Self {
                Self(v)
            }
        }
    };
}
#[derive(Default)]
struct Num(f64);
impl Scalar for Num {
    fn from_i64(v: i64) -> Self {
        Self(v as f64)
    }
    fn from_u64(v: u64) -> Self {
        Self(v as f64)
    }
    fn from_f64(v: f64) -> Self {
        Self(v)
    }
}
numeric!(UnitNum, 1.0);
#[derive(Default)]
struct Unsigned(Option<u64>);
impl Scalar for Unsigned {
    fn from_i64(v: i64) -> Self {
        Self(u64::try_from(v).ok())
    }
    fn from_u64(v: u64) -> Self {
        Self(Some(v))
    }
}
// Text fields borrow plain strings instead of allocating one String per
// field per state; escaped strings arrive owned and stay owned.
struct Text<'a>(Option<Cow<'a, str>>);
impl<'de> Deserialize<'de> for Text<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Text<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON text")
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                v: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(Text(Some(Cow::Borrowed(v))))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Text(Some(Cow::Owned(v.to_owned()))))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Text(Some(Cow::Owned(v))))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(Text(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(Text(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(Text(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(Text(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Text(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Text(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<Validate>()?.is_some() {}
                Ok(Text(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    map.next_value::<Validate>()?;
                }
                Ok(Text(None))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Default)]
pub(super) struct Entries<'a>(pub(super) Option<Vec<Entry<'a>>>);
impl<'de> Container<'de> for Entries<'de> {
    fn seq<A: SeqAccess<'de>>(mut seq: A) -> Result<Self, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = seq.next_element()? {
            entries.push(entry);
        }
        Ok(Self(Some(entries)))
    }
}
impl<'de> Deserialize<'de> for Entries<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        container(d)
    }
}
object!(pub(super) Gameplay<'a> { states: Entries<'a> = Entries::default() => typed });
object!(pub SoundId<'a> { id: Option<Cow<'a, str>> = None => text });
object!(pub Sound<'a> {
    volume: f64 = 1.0 => unit,
    pitch: f64 = 1.0 => unit,
    on_break as "break": SoundId<'a> = SoundId::default() => typed,
    step: SoundId<'a> = SoundId::default() => typed,
    place: SoundId<'a> = SoundId::default() => typed,
    hit: SoundId<'a> = SoundId::default() => typed,
    fall: SoundId<'a> = SoundId::default() => typed,
});
object!(pub Entry<'a> {
    id: Option<u64> = None => unsigned,
    emission: Value = Value::Null => typed,
    dynamic_light: bool = false => flag,
    dampening: Value = Value::Null => typed,
    skylight_down: bool = false => flag,
    shape_occlusion: bool = false => flag,
    can_occlude: bool = false => flag,
    solid_render: bool = false => flag,
    hardness: Value = Value::Null => typed,
    requires_tool: bool = false => flag,
    replaceable: bool = false => flag,
    random_ticks: bool = false => flag,
    block_entity: bool = false => flag,
    liquid: bool = false => flag,
    ignited_by_lava: bool = false => flag,
    push: Option<Cow<'a, str>> = None => text,
    render_shape: Option<Cow<'a, str>> = None => text,
    no_destroy_overlay: bool = false => flag,
    full_collision: bool = false => flag,
    friction: f64 = 0.0 => num,
    explosion_resistance: f64 = 0.0 => num,
    item: Option<Cow<'a, str>> = None => text,
    pick_item: Option<Cow<'a, str>> = None => text,
    sound: Sound<'a> = Sound::default() => typed,
    offset: bool = false => flag,
    outline_offset: Option<bool> = None => optflag,
    spawn_terrain_particles: Option<bool> = None => optflag,
    map_color: Option<u64> = None => unsigned,
    outline: Option<&'a RawValue> = None => typed,
    outline_edges: Option<&'a RawValue> = None => typed,
});
