//! Item components by the shape of their vanilla stream codec: one description
//! per component, read both ways, from the saved form to the wire and back.
//! A component with its own encoder in `lan::guest` and decoder in
//! `item_sync` is not listed here.
use horizon_core::nbt::Tag;
use horizon_protocol::buf::{Reader, Writer};
use horizon_world::datafix::dynamic::{as_bool_opt, as_number};

pub(crate) enum Shape {
    Bool,
    VarInt {
        min: i32,
    },
    Float,
    FloatRange(f32, f32),
    DebugStickState,
    Ident,
    /// Saved and sent as the same NBT (a codec with no stream codec of its own).
    /// The client refuses the whole packet if it can't decode it, so what
    /// names a registry entry is checked first.
    Recipes,
    ContainerLoot,
    /// `DispenseBehavior.CODEC`: a registry name or an inline behavior list.
    DispenseBehavior,
    /// `MapDecorations.CODEC`: each decoration's type is a registry entry.
    MapDecorations,
    /// `LockCode.CODEC`: an item predicate, whose items are registry entries.
    Lock,
    Compound,
    Unit,
    /// An entry of a registry, by its id.
    Id(&'static str),
    /// `ByteBufCodecs.holder`: the id plus one. An entry written out in
    /// place (id 0) uses the registry's direct codec when supported.
    Holder(&'static str, Option<&'static Shape>),
    Description,
    HolderSet(&'static str),
    Sound,
    Enum(&'static [(i32, &'static str)]),
    Dye,
    /// `ResolvableInt` or `ResolvableFloat`: the number, or a key to it.
    Resolvable(&'static Shape),
    /// `ByteBufCodecs.INT`.
    Int,
    Record(&'static [Field]),
    List(&'static Shape),
    /// `ItemStackTemplate`.
    Template,
    /// `TypedEntityData`: the type's registry id, then the data without it.
    Typed(&'static str),
}

pub(crate) struct Field {
    key: &'static str,
    shape: Shape,
    absent: Absent,
}

/// What a field the saved form leaves out stands for.
enum Absent {
    Required,
    /// Sent behind a presence flag.
    Optional,
    /// The codec's default, which the saved form omits.
    Is(fn() -> Tag),
}

const fn required(key: &'static str, shape: Shape) -> Field {
    Field {
        key,
        shape,
        absent: Absent::Required,
    }
}
const fn optional(key: &'static str, shape: Shape) -> Field {
    Field {
        key,
        shape,
        absent: Absent::Optional,
    }
}
const fn default(key: &'static str, shape: Shape, is: fn() -> Tag) -> Field {
    Field {
        key,
        shape,
        absent: Absent::Is(is),
    }
}

fn yes() -> Tag {
    Tag::Byte(1)
}
fn no() -> Tag {
    Tag::Byte(0)
}
fn zero() -> Tag {
    Tag::Float(0f32.to_bits())
}
fn one() -> Tag {
    Tag::Float(1f32.to_bits())
}

const NON_NEGATIVE: Shape = Shape::FloatRange(0.0, f32::MAX);
// Smallest positive float, including subnormals.
const POSITIVE: Shape = Shape::FloatRange(f32::from_bits(1), f32::MAX);
const UNIT_INTERVAL: Shape = Shape::FloatRange(0.0, 1.0);

// Instrument.DIRECT_STREAM_CODEC: the instrument and its sound are independent holders.
const INSTRUMENT: Shape = Shape::Record(&[
    required("sound_event", Shape::Sound),
    required("use_duration", NON_NEGATIVE),
    required("range", POSITIVE),
    default("durability_damage", Shape::VarInt { min: 0 }, || {
        Tag::Int(0)
    }),
    required("description", Shape::Description),
]);
const TRIM_MATERIAL: Shape = Shape::Record(&[
    required("palette_id", Shape::Ident),
    required("description", Shape::Description),
]);

const PIERCING: &[Field] = &[
    default("deals_knockback", Shape::Bool, yes),
    default("dismounts", Shape::Bool, no),
    optional("sound", Shape::Sound),
    optional("hit_sound", Shape::Sound),
];
const REDUCTION: &Shape = &Shape::Record(&[
    default("horizontal_blocking_angle", POSITIVE, || {
        Tag::Float(90f32.to_bits())
    }),
    optional("type", Shape::HolderSet("minecraft:damage_type")),
    required("base", Shape::Float),
    required("factor", Shape::Float),
]);
const ITEM_DAMAGE: &[Field] = &[
    required("threshold", NON_NEGATIVE),
    required("base", Shape::Float),
    required("factor", Shape::Float),
];
const BLOCKS_ATTACKS: &[Field] = &[
    default("block_delay_seconds", NON_NEGATIVE, zero),
    default("disable_cooldown_scale", NON_NEGATIVE, one),
    default("damage_reductions", Shape::List(REDUCTION), || {
        Tag::List(vec![Tag::compound([("base", zero()), ("factor", one())])])
    }),
    default("item_damage", Shape::Record(ITEM_DAMAGE), || {
        Tag::compound([("threshold", one()), ("base", zero()), ("factor", one())])
    }),
    optional("bypassed_by", Shape::HolderSet("minecraft:damage_type")),
    optional("block_sound", Shape::Sound),
    optional("disabled_sound", Shape::Sound),
];
const SWING: Shape = Shape::Record(&[
    default(
        "type",
        Shape::Enum(&[(0, "none"), (1, "whack"), (2, "stab")]),
        || Tag::String("whack".into()),
    ),
    default("duration", Shape::VarInt { min: 0 }, || Tag::Int(6)),
]);
const TROPICAL_PATTERNS: &[(i32, &str)] = &[
    (0, "kob"),
    (256, "sunstreak"),
    (512, "snooper"),
    (768, "dasher"),
    (1024, "brinely"),
    (1280, "spotty"),
    (1, "flopper"),
    (257, "stripey"),
    (513, "glitter"),
    (769, "blockfish"),
    (1025, "betty"),
    (1281, "clayfish"),
];

/// The description of component `name`, if it has one here.
pub(crate) fn shape(name: &str) -> Option<Shape> {
    use Shape::{Dye, Enum, Id, Record};
    Some(match name.strip_prefix("minecraft:")? {
        "use_effects" => Record(
            const {
                &[
                    default("can_sprint", Shape::Bool, no),
                    default("interact_vibrations", Shape::Bool, yes),
                    default("speed_multiplier", UNIT_INTERVAL, || {
                        Tag::Float(0.2f32.to_bits())
                    }),
                ]
            },
        ),
        "food" => Record(
            const {
                &[
                    required("nutrition", Shape::VarInt { min: 0 }),
                    required("saturation", Shape::Float),
                    default("can_always_eat", Shape::Bool, no),
                ]
            },
        ),
        "use_remainder" | "sulfur_cube_content" => Shape::Template,
        "use_cooldown" => Record(
            const {
                &[
                    required("seconds", POSITIVE),
                    optional("cooldown_group", Shape::Ident),
                ]
            },
        ),
        "weapon" => Record(
            const {
                &[
                    default("item_damage_per_attack", Shape::VarInt { min: 0 }, || {
                        Tag::Int(1)
                    }),
                    default("disable_blocking_for_seconds", NON_NEGATIVE, zero),
                ]
            },
        ),
        "enchantable" => Record(const { &[required("value", Shape::VarInt { min: 1 })] }),
        "repairable" => Record(const { &[required("items", Shape::HolderSet("minecraft:item"))] }),
        "piercing_weapon" => Record(PIERCING),
        "blocks_attacks" => Record(BLOCKS_ATTACKS),
        "damage_resistant" => {
            Record(const { &[required("types", Shape::HolderSet("minecraft:damage_type"))] })
        }
        "damage_type" => Id("minecraft:damage_type"),
        "minimum_attack_charge" => UNIT_INTERVAL,
        "potion_duration_scale" => NON_NEGATIVE,
        "attack_animation" | "interact_animation" => SWING,
        "block_transformer" => Id("minecraft:block_transformer"),
        "villager_food" => Record(const { &[required("nutrition", Shape::VarInt { min: 1 })] }),
        "compostable" => Record(const { &[required("layers", Shape::Resolvable(&Shape::Int))] }),
        "cooking_fuel" => Record(
            const {
                &[
                    required("burn_time", Shape::Resolvable(&Shape::Int)),
                    required("speed_multiplier", Shape::Resolvable(&Shape::Float)),
                ]
            },
        ),
        "brewing_fuel" => Record(
            const {
                &[
                    required("uses", Shape::Resolvable(&Shape::Int)),
                    required("speed_multiplier", Shape::Resolvable(&Shape::Float)),
                ]
            },
        ),
        "mob_visibility" => Record(
            const {
                &[
                    required(
                        "targeting_entity_types",
                        Shape::HolderSet("minecraft:entity_type"),
                    ),
                    required("visibility", Shape::FloatRange(0.0, 10.0)),
                ]
            },
        ),
        "provides_banner_patterns" => Shape::HolderSet("minecraft:banner_pattern"),
        "pot_decorations" => Record(
            const {
                &[
                    optional("back", Shape::Template),
                    optional("left", Shape::Template),
                    optional("right", Shape::Template),
                    optional("front", Shape::Template),
                ]
            },
        ),
        "entity_data" => Shape::Typed("minecraft:entity_type"),
        "block_entity_data" => Shape::Typed("minecraft:block_entity_type"),
        "bucket_entity_data" | "intangible_projectile" => Shape::Compound,
        "debug_stick_state" => Shape::DebugStickState,
        "recipes" => Shape::Recipes,
        "container_loot" => Shape::ContainerLoot,
        "map_decorations" => Shape::MapDecorations,
        "lock" => Shape::Lock,
        "dispense_behavior" => Shape::DispenseBehavior,
        "jukebox_playable" => Shape::Holder("minecraft:jukebox_song", None),
        "instrument" => Shape::Holder("minecraft:instrument", Some(&INSTRUMENT)),
        "provides_trim_material" => Shape::Holder("minecraft:trim_material", Some(&TRIM_MATERIAL)),
        "glider" => Shape::Unit,
        "note_block_sound" => Shape::Ident,
        "break_sound" => Shape::Sound,
        "waxed" => Shape::Unit,
        "provides_pottery_pattern" => Id("minecraft:decorated_pot_pattern"),
        "villager/variant" => Id("minecraft:villager_type"),
        "wolf/variant" => Id("minecraft:wolf_variant"),
        "wolf/sound_variant" => Id("minecraft:wolf_sound_variant"),
        "pig/variant" => Id("minecraft:pig_variant"),
        "pig/sound_variant" => Id("minecraft:pig_sound_variant"),
        "cow/variant" => Id("minecraft:cow_variant"),
        "cow/sound_variant" => Id("minecraft:cow_sound_variant"),
        "chicken/variant" => Id("minecraft:chicken_variant"),
        "chicken/sound_variant" => Id("minecraft:chicken_sound_variant"),
        "zombie_nautilus/variant" => Id("minecraft:zombie_nautilus_variant"),
        "frog/variant" => Id("minecraft:frog_variant"),
        "cat/variant" => Id("minecraft:cat_variant"),
        "cat/sound_variant" => Id("minecraft:cat_sound_variant"),
        "dye"
        | "wolf/collar"
        | "cat/collar"
        | "sheep/color"
        | "shulker/color"
        | "tropical_fish/base_color"
        | "tropical_fish/pattern_color"
        | "cushion/color" => Dye,
        "tropical_fish/pattern" => Enum(TROPICAL_PATTERNS),
        "fox/variant" => Enum(const { &[(0, "red"), (1, "snow")] }),
        "salmon/size" => Enum(const { &[(0, "small"), (1, "medium"), (2, "large")] }),
        "parrot/variant" => Enum(
            const {
                &[
                    (0, "red_blue"),
                    (1, "blue"),
                    (2, "green"),
                    (3, "yellow_blue"),
                    (4, "gray"),
                ]
            },
        ),
        "mooshroom/variant" => Enum(const { &[(0, "red"), (1, "brown")] }),
        "rabbit/variant" => Enum(
            const {
                &[
                    (0, "brown"),
                    (1, "white"),
                    (2, "black"),
                    (3, "white_splotched"),
                    (4, "gold"),
                    (5, "salt"),
                    (99, "evil"),
                ]
            },
        ),
        "horse/variant" => Enum(
            const {
                &[
                    (0, "white"),
                    (1, "creamy"),
                    (2, "chestnut"),
                    (3, "brown"),
                    (4, "black"),
                    (5, "gray"),
                    (6, "dark_brown"),
                ]
            },
        ),
        "llama/variant" => {
            Enum(const { &[(0, "creamy"), (1, "white"), (2, "brown"), (3, "gray")] })
        }
        "axolotl/variant" => Enum(
            const {
                &[
                    (0, "lucy"),
                    (1, "wild"),
                    (2, "gold"),
                    (3, "cyan"),
                    (4, "blue"),
                ]
            },
        ),
        _ => return None,
    })
}

/// What writing needs from the connection.
pub(crate) struct Encode<'a> {
    pub blocks: Option<&'a horizon_world::registry::BlockRegistry>,
    /// The network id of a name in a registry.
    pub id: &'a dyn Fn(&str, &str) -> Option<i32>,
    /// A saved `ItemStackTemplate`'s bytes.
    pub template: &'a dyn Fn(&Tag) -> Option<Vec<u8>>,
    /// A saved sound event's bytes (a holder).
    pub sound: &'a dyn Fn(&Tag, &mut Writer) -> Option<()>,
    /// A saved holder set's bytes.
    pub holder_set: &'a dyn Fn(&str, &Tag, &mut Writer) -> Option<()>,
}

/// What reading needs from the connection.
pub(crate) struct Decode<'a> {
    pub creative: Option<super::Creative<'a>>,
    pub id: &'a dyn Fn(&str, &str) -> Option<i32>,
    /// The name of a network id in a registry.
    pub name: &'a dyn Fn(&str, i32) -> Option<String>,
    pub template: &'a dyn Fn(&mut Reader) -> Option<Tag>,
}

fn dyes() -> impl Iterator<Item = &'static str> {
    crate::block_entity_render::DYES.iter().map(|d| d.0)
}

/// `name` with its namespace, if it is a resource location.
fn identifier(name: &str) -> Option<String> {
    horizon_client_core::identifier::parse_identifier(name).filter(|id| id.len() <= 32767)
}

fn text(value: &Tag) -> Option<String> {
    match value {
        Tag::String(text) => text.to_string().ok(),
        _ => None,
    }
}

// ExtraCodecs uses Float.compareTo, where negative zero is below zero.
fn checked_float(n: f32, min: f32, max: f32) -> Option<f32> {
    (n.total_cmp(&min).is_ge() && n.total_cmp(&max).is_le()).then_some(n)
}

// ComponentSerialization.CODEC accepts a literal, a nonempty sequence or a
// contents record. Keep the original NBT, including style and siblings.
fn description(value: &Tag) -> Option<&Tag> {
    let mut pending = vec![value];
    while let Some(part) = pending.pop() {
        match part {
            Tag::String(_) => {}
            Tag::List(parts) if !parts.is_empty() => pending.extend(parts),
            Tag::Compound(_) => {
                if ![
                    "text",
                    "translate",
                    "selector",
                    "keybind",
                    "nbt",
                    "sprite",
                    "player",
                ]
                .iter()
                .any(|key| matches!(part.get(key), Some(Tag::String(_))))
                    && !matches!(
                        part.get("score").or_else(|| part.get("player")),
                        Some(Tag::Compound(_))
                    )
                {
                    return None;
                }
                if let Some(extra) = part.get("extra") {
                    let Tag::List(parts) = extra else { return None };
                    if parts.is_empty() {
                        return None;
                    }
                    pending.extend(parts);
                }
            }
            _ => return None,
        }
    }
    Some(value)
}

impl Shape {
    /// The persistent codec also decodes the wire NBT. Check it before
    /// broadcasting saved data and before committing a creative edit.
    fn check_nbt(
        &self,
        value: &Tag,
        blocks: Option<&horizon_world::registry::BlockRegistry>,
        id: &dyn Fn(&str, &str) -> Option<i32>,
    ) -> Option<()> {
        let entry = |registry: &str, tag: &Tag| id(registry, &identifier(&text(tag)?)?);
        match self {
            Self::Recipes => {
                let Tag::List(keys) = value else { return None };
                for key in keys {
                    identifier(&text(key)?)?;
                }
            }
            Self::ContainerLoot => {
                let (table, _) =
                    horizon_items::item_data::ingredient_components::container_loot_fields(value)
                        .ok()?;
                identifier(&text(table)?)?;
            }
            Self::DebugStickState => {
                let Tag::Compound(entries) = value else {
                    return None;
                };
                for (block, property) in entries {
                    let block = identifier(&block.to_string().ok()?)?;
                    let registry = blocks?;
                    registry
                        .state(registry.default_state(&block)?)?
                        .properties
                        .get(&text(property)?)?;
                }
            }
            Self::DispenseBehavior if matches!(value, Tag::List(_)) => {
                for behavior in crate::dispense_behavior::inline(value).ok()? {
                    if let Some((registry, name)) = behavior.reference() {
                        id(registry, name)?;
                    }
                }
            }
            Self::DispenseBehavior => {
                entry("minecraft:dispense_behavior", value)?;
            }
            Self::MapDecorations => {
                let Tag::Compound(decorations) = value else {
                    return None;
                };
                for decoration in decorations.values() {
                    entry("minecraft:map_decoration_type", decoration.get("type")?)?;
                    for number in ["x", "z", "rotation"] {
                        as_number(decoration.get(number)?)?;
                    }
                }
            }
            Self::Lock => {
                let Tag::Compound(_) = value else { return None };
                if let Some(items) = value.get("items") {
                    if let Some(tag) =
                        text(items).and_then(|s| s.strip_prefix('#').map(str::to_owned))
                    {
                        identifier(&tag)?;
                    } else {
                        let list = match items {
                            Tag::List(list) => list.as_slice(),
                            _ => std::slice::from_ref(items),
                        };
                        for item in list {
                            entry("minecraft:item", item)?;
                        }
                    }
                }
                if let Some(count) = value.get("count") {
                    if matches!(count, Tag::Compound(_)) {
                        for key in ["min", "max"] {
                            if let Some(bound) = count.get(key) {
                                as_number(bound)?;
                            }
                        }
                    } else {
                        as_number(count)?;
                    }
                }
                for (key, registry) in [
                    ("components", "minecraft:data_component_type"),
                    ("predicates", "minecraft:data_component_predicate_type"),
                ] {
                    if let Some(tag) = value.get(key) {
                        let Tag::Compound(matchers) = tag else {
                            return None;
                        };
                        for name in matchers.keys() {
                            id(registry, &identifier(&name.to_string().ok()?)?)?;
                        }
                    }
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// The wire bytes of the saved `value`, or `None` if it has none.
    pub(crate) fn encode(&self, value: &Tag, cx: &Encode) -> Option<Vec<u8>> {
        let mut w = Writer::new();
        self.write(value, cx, &mut w)?;
        Some(w.data)
    }

    fn write(&self, value: &Tag, cx: &Encode, w: &mut Writer) -> Option<()> {
        match self {
            Self::Bool => w.bool(as_bool_opt(Some(value))?),
            Self::VarInt { min } => {
                let n = as_number(value)?.int_value();
                (n >= *min).then_some(())?;
                w.varint(n);
            }
            Self::Int => w.i32(as_number(value)?.int_value()),
            Self::Float => w.f32(as_number(value)?.float_value()),
            Self::FloatRange(min, max) => {
                let n = as_number(value)?.float_value();
                w.f32(checked_float(n, *min, *max)?);
            }
            Self::Ident => w.string(&identifier(&text(value)?)?),
            Self::DebugStickState
            | Self::Recipes
            | Self::ContainerLoot
            | Self::DispenseBehavior
            | Self::MapDecorations
            | Self::Lock => {
                self.check_nbt(value, cx.blocks, cx.id)?;
                w.nbt(value);
            }
            Self::Compound => match value {
                Tag::Compound(_) => w.nbt(value),
                _ => return None,
            },
            Self::Unit => {
                let Tag::Compound(_) = value else { return None };
            }
            Self::Id(registry) => w.varint((cx.id)(registry, &identifier(&text(value)?)?)?),
            Self::Description => w.nbt(description(value)?),
            Self::Holder(_, Some(direct)) if matches!(value, Tag::Compound(_)) => {
                w.varint(0);
                direct.write(value, cx, w)?;
            }
            Self::Holder(registry, _) => {
                w.varint((cx.id)(registry, &identifier(&text(value)?)?)?.checked_add(1)?)
            }
            Self::HolderSet(registry) => (cx.holder_set)(registry, value, w)?,
            Self::Sound => (cx.sound)(value, w)?,
            Self::Enum(names) => {
                let name = text(value)?;
                w.varint(names.iter().find(|(_, n)| *n == name)?.0);
            }
            Self::Dye => {
                let name = text(value)?;
                w.varint(dyes().position(|d| d == name)? as i32);
            }
            Self::Resolvable(number) => match text(value) {
                Some(key) => {
                    w.bool(false);
                    w.string(&identifier(&key)?);
                }
                None => {
                    w.bool(true);
                    number.write(value, cx, w)?;
                }
            },
            Self::Record(fields) => {
                let Tag::Compound(_) = value else { return None };
                for field in *fields {
                    let found = value.get(field.key);
                    match &field.absent {
                        Absent::Required => field.shape.write(found?, cx, w)?,
                        Absent::Optional => {
                            w.bool(found.is_some());
                            if let Some(found) = found {
                                field.shape.write(found, cx, w)?;
                            }
                        }
                        Absent::Is(is) => match found {
                            Some(found) => field.shape.write(found, cx, w)?,
                            None => field.shape.write(&is(), cx, w)?,
                        },
                    }
                }
            }
            Self::List(each) => {
                let Tag::List(list) = value else { return None };
                w.varint(i32::try_from(list.len()).ok()?);
                for entry in list {
                    each.write(entry, cx, w)?;
                }
            }
            Self::Template => w.bytes(&(cx.template)(value)?),
            Self::Typed(registry) => {
                let Tag::Compound(data) = value else {
                    return None;
                };
                let mut data = data.clone();
                let kind = text(&data.remove(&"id".into())?)?;
                w.varint((cx.id)(registry, &identifier(&kind)?)?);
                w.nbt(&Tag::Compound(data));
            }
        }
        Some(())
    }

    /// The saved form of a component's wire bytes: `None` unless they are
    /// exactly one value this side can name.
    pub(crate) fn decode(&self, bytes: &[u8], cx: &Decode) -> Option<Tag> {
        let mut r = Reader::new(bytes);
        let value = self.read(&mut r, cx)?;
        (r.remaining() == 0).then_some(value)
    }

    fn read(&self, r: &mut Reader, cx: &Decode) -> Option<Tag> {
        let string = |s: &str| Tag::String(s.into());
        Some(match self {
            Self::Bool => Tag::Byte(i8::from(r.bool().ok()?)),
            Self::VarInt { min } => {
                let n = r.varint().ok()?;
                (n >= *min).then_some(Tag::Int(n))?
            }
            Self::Int => Tag::Int(r.i32().ok()?),
            Self::Float => Tag::Float(r.f32().ok()?.to_bits()),
            // The range is the saved form's. The network takes any number, and only a
            // creative edit is held to both (`ItemStack.validatedStreamCodec`).
            Self::FloatRange(min, max) => {
                let n = r.f32().ok()?;
                if cx.creative.is_some() {
                    checked_float(n, *min, *max)?;
                }
                Tag::Float(n.to_bits())
            }
            Self::Ident => string(&identifier(&r.string(32767).ok()?)?),
            Self::DebugStickState
            | Self::Recipes
            | Self::ContainerLoot
            | Self::DispenseBehavior
            | Self::MapDecorations
            | Self::Lock => {
                let value = r.nbt().ok()?;
                if let Some(creative) = cx.creative {
                    self.check_nbt(&value, creative.blocks, cx.id)?;
                }
                value
            }
            Self::Compound => match r.nbt().ok()? {
                value @ Tag::Compound(_) => value,
                _ => return None,
            },
            Self::Unit => Tag::Compound(Default::default()),
            Self::Id(registry) => string(&(cx.name)(registry, r.varint().ok()?)?),
            Self::Description => {
                let value = r.nbt().ok()?;
                description(&value)?;
                value
            }
            Self::Holder(registry, direct) => match r.varint().ok()? {
                0 => (*direct)?.read(r, cx)?,
                id if id > 0 => string(&(cx.name)(registry, id - 1)?),
                _ => return None,
            },
            Self::HolderSet(registry) => match r.varint().ok()? {
                0 => string(&format!("#{}", identifier(&r.string(32767).ok()?)?)),
                n => {
                    let n = usize::try_from(n.checked_sub(1)?).ok()?;
                    if n > r.remaining() {
                        return None;
                    }
                    let mut names = (0..n)
                        .map(|_| Some(string(&(cx.name)(registry, r.varint().ok()?)?)))
                        .collect::<Option<Vec<_>>>()?;
                    match names.len() {
                        1 => names.pop()?,
                        _ => Tag::List(names),
                    }
                }
            },
            Self::Sound => match r.varint().ok()? {
                0 => {
                    let id = string(&identifier(&r.string(32767).ok()?)?);
                    let mut fields = vec![("sound_id", id)];
                    if r.bool().ok()? {
                        fields.push(("range", Tag::Float(r.f32().ok()?.to_bits())));
                    }
                    Tag::compound(fields)
                }
                n => string(&(cx.name)("minecraft:sound_event", n.checked_sub(1)?)?),
            },
            Self::Enum(names) => {
                let id = r.varint().ok()?;
                string(names.iter().find(|(i, _)| *i == id)?.1)
            }
            Self::Dye => string(dyes().nth(usize::try_from(r.varint().ok()?).ok()?)?),
            Self::Resolvable(number) => {
                if r.bool().ok()? {
                    number.read(r, cx)?
                } else {
                    string(&identifier(&r.string(32767).ok()?)?)
                }
            }
            Self::Record(fields) => {
                let mut out = Vec::new();
                for field in *fields {
                    if matches!(field.absent, Absent::Optional) && !r.bool().ok()? {
                        continue;
                    }
                    let value = field.shape.read(r, cx)?;
                    if matches!(&field.absent, Absent::Is(is) if is() == value) {
                        continue;
                    }
                    out.push((field.key, value));
                }
                Tag::compound(out)
            }
            Self::List(each) => {
                let n = r.count(r.remaining()).ok()?;
                let mut list = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    list.push(each.read(r, cx)?);
                }
                Tag::List(list)
            }
            Self::Template => (cx.template)(r)?,
            Self::Typed(registry) => {
                let kind = (cx.name)(registry, r.varint().ok()?)?;
                let Tag::Compound(mut data) = r.nbt().ok()? else {
                    return None;
                };
                data.insert("id".into(), string(&kind));
                Tag::Compound(data)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRIES: [&str; 2] = ["minecraft:stone", "minecraft:dirt"];

    fn id(_: &str, name: &str) -> Option<i32> {
        ENTRIES.iter().position(|e| *e == name).map(|i| i as i32)
    }

    fn holder_set(_: &str, value: &Tag, w: &mut Writer) -> Option<()> {
        w.varint(2);
        w.varint(id("", &text(value)?)?);
        Some(())
    }

    fn write(name: &str, snbt: &str) -> Option<Vec<u8>> {
        let value = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
        shape(name).unwrap().encode(
            &value,
            &Encode {
                blocks: None,
                id: &id,
                template: &|_| None,
                sound: &|_, _| None,
                holder_set: &holder_set,
            },
        )
    }

    fn read(name: &str, bytes: &[u8]) -> Option<Tag> {
        shape(name).unwrap().decode(
            bytes,
            &Decode {
                creative: None,
                id: &id,
                name: &|_, id| {
                    ENTRIES
                        .get(usize::try_from(id).ok()?)
                        .map(|n| n.to_string())
                },
                template: &|_| None,
            },
        )
    }

    #[test]
    fn a_component_reads_back_as_it_was_saved() {
        for (name, snbt) in [
            ("minecraft:food", "{nutrition:4,saturation:2.5f}"),
            // Every field at its default, the list and its record too.
            ("minecraft:blocks_attacks", "{}"),
            (
                "minecraft:blocks_attacks",
                r#"{damage_reductions:[{base:1.0f,factor:0.5f,type:"minecraft:dirt"}]}"#,
            ),
            (
                "minecraft:cooking_fuel",
                r#"{burn_time:200,speed_multiplier:"a:b"}"#,
            ),
            ("minecraft:attack_animation", r#"{type:"stab",duration:17}"#),
            ("minecraft:entity_data", r#"{id:"minecraft:dirt",NoAI:1b}"#),
            (
                "minecraft:dispense_behavior",
                r#"[{type:"minecraft:insert_into_container"},{type:"minecraft:drop_item"}]"#,
            ),
            ("minecraft:tropical_fish/pattern", r#""clayfish""#),
            ("minecraft:dye", r#""red""#),
        ] {
            let bytes = write(name, snbt).unwrap();
            let saved = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
            assert_eq!(read(name, &bytes), Some(saved), "{name}={snbt}");
        }
    }

    #[test]
    fn creative_dispense_lists_require_bound_transformers_and_named_sounds() {
        use crate::item_sync::Creative;
        use serde_json::json;

        let mut list = json!([
            {"type":"transform_block", "transformer":"honeycomb"},
            {"type":"shoot_projectile", "offset":[0,0,0], "scale":1, "uncertainty":0, "power":128,
             "sound":{"sound":"example:launch", "volume":1, "pitch":1}}
        ]);
        let edit = |list: &serde_json::Value| {
            let mut w = Writer::new();
            w.nbt(&crate::lan::data::json_to_nbt(list));
            Shape::DispenseBehavior.decode(
                &w.data,
                &Decode {
                    creative: Some(Creative { blocks: None }),
                    id: &|registry, name| match (registry, name) {
                        ("minecraft:block_transformer", "minecraft:honeycomb")
                        | ("minecraft:sound_event", "example:launch") => Some(0),
                        _ => None,
                    },
                    name: &|_, _| None,
                    template: &|_| None,
                },
            )
        };
        assert!(edit(&list).is_some());
        list[1]["sound"]["sound"] = json!("example:missing");
        assert!(edit(&list).is_none());
        list[1]["sound"]["sound"] = json!({"sound_id":"example:custom"});
        assert!(edit(&list).is_some());
        list[0]["transformer"] = json!("example:missing");
        assert!(edit(&list).is_none());
    }

    #[test]
    fn what_names_nothing_is_neither_sent_nor_read() {
        // A client refuses the whole packet over an entry it doesn't have.
        assert_eq!(write("minecraft:dispense_behavior", r#""a:none""#), None);
        assert_eq!(
            write(
                "minecraft:dispense_behavior",
                r#"[{type:"transform_block",transformer:"a:none"}]"#,
            ),
            None
        );
        assert_eq!(write("minecraft:note_block_sound", r#""not a name""#), None);
        assert_eq!(write("minecraft:lock", r#"{items:"a:none"}"#), None);
        assert_eq!(read("minecraft:block_transformer", &[9]), None);
        // Cut short, padded, or claiming more than it holds.
        assert_eq!(read("minecraft:food", &[1, 0]), None);
        assert_eq!(read("minecraft:enchantable", &[1, 1]), None);
        assert_eq!(
            read("minecraft:repairable", &[0xff, 0xff, 0xff, 0x0f]),
            None
        );
    }
}
