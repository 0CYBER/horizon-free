//! SynchedEntityData values (ClientboundSetEntityDataPacket): an entry index,
//! the EntityDataSerializers id, and the serializer's value, ending with 0xFF.
//! Serializers Horizon cannot decode end the list early; the entries before
//! them are kept.
use crate::{
    Result,
    adapter::{ids, pinned_ids::particle_type},
    buf::{Codec, Reader, Writer},
    item::{Slot, Stack, Template},
};
use horizon_core::nbt::Tag;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(i8),
    Int(i32),
    Long(i64),
    Float(f32),
    String(String),
    Text(Tag),
    OptText(Option<Tag>),
    Item(Option<Stack>),
    Bool(bool),
    Floats(Vec<f32>),
    Pos([i32; 3]),
    OptPos(Option<[i32; 3]>),
    OptUuid(Option<u128>),
    OptGlobalPos(Option<crate::packets::play::GlobalPos>),
    /// Any VarInt-valued serializer (direction, block state, pose, variants ...).
    Id(i32),
    /// Several VarInts (VillagerData).
    Ids(Vec<i32>),
    /// A named outfit override at [`HORIZON_VILLAGER_TYPE`]; `None` clears it.
    VillagerType(Option<Arc<str>>),
    /// A particle choice: the `minecraft:particle_type` id plus its data.
    /// Rendered nowhere (the client spawns no world particles yet); decoded
    /// so the rest of an entry list survives a particle slot.
    Particle(Particle),
    /// A particle list (PARTICLES: a VarInt count, then each particle).
    Particles(Vec<Particle>),
    /// A `ResolvableProfile` (a mannequin's DATA_PROFILE).
    Profile(Profile),
}
/// `ResolvableProfile.STREAM_CODEC`: the GameProfile a mannequin or player
/// head resolves — either a full profile (id, name and properties on the
/// wire) or a partial one (a name and/or id to look up) — followed by a
/// `PlayerSkin.Patch` of texture overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub name: Option<String>,
    pub uuid: Option<u128>,
    /// `PropertyMap`: its `textures` property carries the skin.
    pub properties: Vec<crate::packets::login::Property>,
    /// `PlayerSkin.Patch`: texture asset ids overriding the profile's.
    pub body: Option<String>,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    /// `PlayerModelType`: true is the slim (4px arms) model.
    pub slim: Option<bool>,
}
/// `ByteBufCodecs.GAME_PROFILE_PROPERTIES`.
fn read_properties(r: &mut Reader) -> Result<Vec<crate::packets::login::Property>> {
    use crate::buf::Codec;
    r.collect(16, crate::packets::login::Property::read)
}
fn write_properties(p: &[crate::packets::login::Property], w: &mut Writer) {
    use crate::buf::Codec;
    w.varint(p.len() as i32);
    p.iter()
        .for_each(|p| crate::packets::login::Property::write(p, w));
}
fn read_profile(r: &mut Reader) -> Result<Profile> {
    let mut p = Profile::default();
    // ByteBufCodecs.either: true is the full GameProfile, false a Partial.
    if r.bool()? {
        p.uuid = Some(r.uuid()?);
        p.name = Some(r.string(16)?);
        p.properties = read_properties(r)?;
    } else {
        if r.bool()? {
            p.name = Some(r.string(16)?);
        }
        if r.bool()? {
            p.uuid = Some(r.uuid()?);
        }
        p.properties = read_properties(r)?;
    }
    // PlayerSkin.Patch: three optional texture ids, then the model type.
    if r.bool()? {
        p.body = Some(r.string(32767)?);
    }
    if r.bool()? {
        p.cape = Some(r.string(32767)?);
    }
    if r.bool()? {
        p.elytra = Some(r.string(32767)?);
    }
    if r.bool()? {
        p.slim = Some(r.bool()?);
    }
    Ok(p)
}
fn write_profile(p: &Profile, w: &mut Writer) {
    let full = p.uuid.is_some() && p.name.is_some();
    w.bool(full);
    if full {
        w.uuid(p.uuid.unwrap_or(0));
        w.string(p.name.as_deref().unwrap_or(""));
    } else {
        w.bool(p.name.is_some());
        if let Some(name) = &p.name {
            w.string(name);
        }
        w.bool(p.uuid.is_some());
        if let Some(uuid) = p.uuid {
            w.uuid(uuid);
        }
    }
    write_properties(&p.properties, w);
    for texture in [&p.body, &p.cape, &p.elytra] {
        w.bool(texture.is_some());
        if let Some(texture) = texture {
            w.string(texture);
        }
    }
    w.bool(p.slim.is_some());
    if let Some(slim) = p.slim {
        w.bool(slim);
    }
}
/// One `ParticleTypes.STREAM_CODEC` value: the `minecraft:particle_type` id,
/// then the data its type carries (26.3 registry order).
#[derive(Clone, Debug, PartialEq)]
pub struct Particle {
    pub id: i32,
    pub data: Option<ParticleData>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ParticleData {
    /// Block state id (block, block_marker, falling_dust, dust_pillar,
    /// block_crumble).
    State(i32),
    /// ARGB color (entity_effect, tinted_leaves, flash).
    Color(i32),
    /// Dust: color then scale.
    ColorScale(i32, f32),
    /// Dust color transition: from color, to color, scale.
    ColorScale2(i32, i32, f32),
    /// Spell (effect, instant_effect): color then power.
    ColorPower(i32, f32),
    /// A bare float (dragon_breath power, sculk_charge roll).
    Scalar(f32),
    /// Delay in ticks (shriek).
    Delay(i32),
    /// Trail: target (3 doubles), ARGB color, duration.
    /// A duration of -1 is the adapter's internal marker for the pre-1.21.4 client-chosen lifetime.
    Trail([f64; 3], i32, i32),
    /// An item (ItemStackTemplate: item, count, patch).
    Item(Stack),
    /// Geyser and geyser_plume: water blocks.
    Geyser(i32),
    /// Geyser_base and geyser_poof: water blocks, then the burst impulse.
    GeyserBase(i32, f32),
    /// Vibration: where it travels to, then its arrival time in ticks.
    Vibration { source: PositionSource, ticks: i32 },
    /// Horizon extension: a native mod's own particle type, by its namespaced
    /// name (`mymod:spark`). Vanilla has no id for it; see `MOD_PARTICLE_ID`.
    Mod(String),
    /// Horizon extension: a native mod particle with four numbers of its own
    /// (`ParticleOptions::data`), the name then four `f32`s. Sent only to a peer that
    /// negotiated `horizon:mod_particle_data`; see `MOD_PARTICLE_DATA_ID`.
    ModData(String, [f32; 4]),
}
/// Horizon extension for a native mod's particle type. Vanilla's
/// `minecraft:particle_type` ids are registry ids and never negative, so this
/// one cannot collide with a vanilla type.
pub const MOD_PARTICLE_ID: i32 = -1;
/// A native mod particle with data (`ParticleData::ModData`). It is a layout of its own, so
/// the name-only `MOD_PARTICLE_ID` entry that an older Horizon peer reads is unchanged; a
/// server sends this one only to a peer that negotiated `horizon:mod_particle_data`.
pub const MOD_PARTICLE_DATA_ID: i32 = -4;
/// Adapter markers: pre-1.20.5 spell providers take their RGB from the spawn velocity.
pub const LEGACY_ENTITY_EFFECT_PARTICLE_ID: i32 = -2;
pub const LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID: i32 = -3;
/// `PositionSource.STREAM_CODEC`: a `minecraft:position_source_type` id
/// (block 0, entity 1), then that type's data.
#[derive(Clone, Debug, PartialEq)]
pub enum PositionSource {
    Block([i32; 3]),
    Entity { id: i32, y_offset: f32 },
}
impl Particle {
    /// A native mod's particle travels as `MOD_PARTICLE_ID` (-1) plus its name.
    /// Vanilla reads the id with `IdMap.byIdOrThrow`, which throws on -1 and
    /// drops the connection, so such a particle may only go to Horizon clients.
    pub fn horizon_only(&self) -> bool {
        matches!(
            self.data,
            Some(ParticleData::Mod(_) | ParticleData::ModData(..))
        )
    }
    /// A pinned particle as a client through 1.21.8 knows it: `effect`, `instant_effect`, `dragon_breath` and
    /// `flash` have no options there (1.21.9 added them), so they carry none.
    pub fn without_plain_options(&mut self) {
        if self.has_options_from_1_21_9()
            && matches!(
                self.data,
                Some(
                    ParticleData::Scalar(_) | ParticleData::ColorPower(..) | ParticleData::Color(_)
                )
            )
        {
            self.data = None;
        }
    }
    /// `dragon_breath`, `effect`, `instant_effect` and `flash`: the particles that gained options in 1.21.9
    /// (`PowerParticleOption`, `SpellParticleOption`, and the colour of `flash`).
    fn has_options_from_1_21_9(&self) -> bool {
        matches!(
            self.id,
            particle_type::DRAGON_BREATH
                | particle_type::EFFECT
                | particle_type::INSTANT_EFFECT
                | particle_type::FLASH
        )
    }
    pub fn read(r: &mut Reader) -> Result<Particle> {
        let id = r.varint()?;
        let id = if matches!(
            id,
            MOD_PARTICLE_ID
                | MOD_PARTICLE_DATA_ID
                | LEGACY_ENTITY_EFFECT_PARTICLE_ID
                | LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID
        ) {
            id
        } else if ids::quirks().legacy_item_nbt && matches!(id, 0 | 21) {
            if id == 0 {
                LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID
            } else {
                LEGACY_ENTITY_EFFECT_PARTICLE_ID
            }
        } else {
            // An id the pinned registry lacks maps to -1, which is also the mod-particle sentinel:
            // it would read the bytes after it as a name.
            match ids::particle(id) {
                mapped if mapped < 0 => {
                    return Err(crate::Error::new(format!(
                        "particle type {id} has no pinned counterpart"
                    )));
                }
                mapped => mapped,
            }
        };
        // A native mod's type: the namespaced name follows the sentinel id.
        if id == MOD_PARTICLE_ID {
            return Ok(Particle {
                id,
                data: Some(ParticleData::Mod(r.string(32767)?)),
            });
        }
        if id == MOD_PARTICLE_DATA_ID {
            let name = r.string(32767)?;
            return Ok(Particle {
                id,
                data: Some(ParticleData::ModData(
                    name,
                    [r.f32()?, r.f32()?, r.f32()?, r.f32()?],
                )),
            });
        }
        // `minecraft:particle_type` registry order as of 26.4.
        let data = match id {
            1 | 2 | 37 | 121 | 125 => Some(ParticleData::State(ids::block_state(r.varint()?))),
            // 1.21.8 and older send `flash` without its colour: white, as the pinned version defaults it.
            particle_type::FLASH if ids::quirks().simple_spell_particles => {
                Some(ParticleData::Color(-1))
            }
            28 | 47 | 53 => Some(ParticleData::Color(r.i32()?)),
            21 => {
                let color = if ids::quirks().components_before_1_21_2 {
                    legacy_rgb(r)?
                } else {
                    r.i32()?
                };
                Some(ParticleData::ColorScale(color, r.f32()?))
            }
            22 => {
                let legacy = ids::quirks().components_before_1_21_2;
                let from = if legacy { legacy_rgb(r)? } else { r.i32()? };
                let scale = if ids::quirks().legacy_item_nbt {
                    Some(r.f32()?)
                } else {
                    None
                };
                let to = if legacy { legacy_rgb(r)? } else { r.i32()? };
                Some(ParticleData::ColorScale2(
                    from,
                    to,
                    if let Some(scale) = scale {
                        scale
                    } else {
                        r.f32()?
                    },
                ))
            }
            particle_type::EFFECT | particle_type::INSTANT_EFFECT => {
                if ids::quirks().simple_spell_particles {
                    Some(ParticleData::ColorPower(-1, 1.0))
                } else {
                    let color = r.i32()?;
                    Some(ParticleData::ColorPower(color, r.f32()?))
                }
            }
            particle_type::DRAGON_BREATH if ids::quirks().simple_spell_particles => {
                Some(ParticleData::Scalar(1.0))
            }
            particle_type::DRAGON_BREATH | 49 => Some(ParticleData::Scalar(r.f32()?)),
            // 26.4 `bubble_column_up` (84) and `current_down` (83) carry a
            // float option (`popChance` / `radius`); they were simple in 26.3.
            83 | 84 => Some(ParticleData::Scalar(r.f32()?)),
            115 => Some(ParticleData::Delay(r.varint()?)),
            60 => {
                let at = [r.f64()?, r.f64()?, r.f64()?];
                let color = r.i32()?;
                let duration = if ids::quirks().trail_without_duration {
                    -1
                } else {
                    r.varint()?
                };
                Some(ParticleData::Trail(at, color, duration))
            }
            58 => Some(ParticleData::Item(Template::read(r)?)),
            59 => {
                let kind = if ids::quirks().vibration_source_identifier {
                    match r.string(32767)?.as_str() {
                        "minecraft:block" => 0,
                        "minecraft:entity" => 1,
                        _ => return Err(crate::Error::new("unknown legacy vibration source")),
                    }
                } else {
                    r.varint()?
                };
                let source = match kind {
                    0 => PositionSource::Block(crate::buf::Pos::read(r)?),
                    1 => {
                        let id = r.varint()?;
                        PositionSource::Entity {
                            id,
                            y_offset: r.f32()?,
                        }
                    }
                    kind => return Err(crate::Error::new(format!("position source type {kind}"))),
                };
                Some(ParticleData::Vibration {
                    source,
                    ticks: r.varint()?,
                })
            }
            7 | 10 => Some(ParticleData::Geyser(r.i32()?)),
            8 | 9 => {
                let water = r.i32()?;
                Some(ParticleData::GeyserBase(water, r.f32()?))
            }
            // Every other registered particle carries no data.
            _ => None,
        };
        Ok(Particle { id, data })
    }
    pub fn write(&self, w: &mut Writer) {
        w.varint(self.id);
        let Some(data) = &self.data else { return };
        // A client through 1.21.8 has no options on these (`read` fills in defaults when it reads them back).
        if self.has_options_from_1_21_9() && ids::quirks_written().simple_spell_particles {
            return;
        }
        // Written for a client before 1.21.2: dust colors are three floats (the reverse of `legacy_rgb`).
        let legacy = matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.components_before_1_21_2);
        match data {
            ParticleData::ColorScale(c, f) if legacy => {
                write_legacy_rgb(*c, w);
                w.f32(*f);
            }
            ParticleData::ColorScale2(a, b, f) if legacy => {
                write_legacy_rgb(*a, w);
                write_legacy_rgb(*b, w);
                w.f32(*f);
            }
            ParticleData::State(s) | ParticleData::Delay(s) => w.varint(*s),
            ParticleData::Color(c) | ParticleData::Geyser(c) => w.i32(*c),
            ParticleData::ColorScale(c, f)
            | ParticleData::ColorPower(c, f)
            | ParticleData::GeyserBase(c, f) => {
                w.i32(*c);
                w.f32(*f);
            }
            ParticleData::ColorScale2(a, b, f) => {
                w.i32(*a);
                w.i32(*b);
                w.f32(*f);
            }
            ParticleData::Scalar(f) => w.f32(*f),
            ParticleData::Trail(at, c, d) => {
                at.iter().for_each(|v| w.f64(*v));
                w.i32(*c);
                // 1.21.4 added the duration.
                if !ids::quirks_written().trail_without_duration {
                    w.varint(*d);
                }
            }
            ParticleData::Item(s) => Template::write(s, w),
            ParticleData::Mod(name) => w.string(name),
            ParticleData::ModData(name, data) => {
                w.string(name);
                for v in data {
                    w.f32(*v);
                }
            }
            ParticleData::Vibration { source, ticks } => {
                // Before 1.20.3 the source kind is a resource identifier, not a VarInt
                // (`vibration_source_identifier` quirk, the read side's mirror).
                let legacy = ids::quirks_written().vibration_source_identifier;
                match source {
                    PositionSource::Block(pos) => {
                        if legacy {
                            w.string("minecraft:block");
                        } else {
                            w.varint(0);
                        }
                        crate::buf::Pos::write(pos, w);
                    }
                    PositionSource::Entity { id, y_offset } => {
                        if legacy {
                            w.string("minecraft:entity");
                        } else {
                            w.varint(1);
                        }
                        w.varint(*id);
                        w.f32(*y_offset);
                    }
                }
                w.varint(*ticks);
            }
        }
    }
}
/// An RGB color as three floats 0..=1 (Vector3f before 1.21.2).
fn write_legacy_rgb(c: i32, w: &mut Writer) {
    for shift in [16, 8, 0] {
        w.f32(((c >> shift) & 0xFF) as f32 / 255.0);
    }
}
// ARGB.colorFromFloat(1, r, g, b), preserving Java's float multiply before flooring.
fn legacy_rgb(r: &mut Reader) -> Result<i32> {
    let red = (r.f32()? * 255.0).floor() as i32;
    let green = (r.f32()? * 255.0).floor() as i32;
    let blue = (r.f32()? * 255.0).floor() as i32;
    // ARGB.color masks each channel: a component outside 0..1 stays in its own byte.
    Ok((255_i32 << 24) | ((red & 0xFF) << 16) | ((green & 0xFF) << 8) | (blue & 0xFF))
}

/// Serializer ids in EntityDataSerializers registration order.
pub mod serializer {
    pub const BYTE: i32 = 0;
    pub const INT: i32 = 1;
    pub const LONG: i32 = 2;
    pub const FLOAT: i32 = 3;
    pub const STRING: i32 = 4;
    pub const COMPONENT: i32 = 5;
    pub const OPTIONAL_COMPONENT: i32 = 6;
    pub const ITEM_STACK: i32 = 7;
    pub const BOOLEAN: i32 = 8;
    pub const ROTATIONS: i32 = 9;
    pub const BLOCK_POS: i32 = 10;
    pub const OPTIONAL_BLOCK_POS: i32 = 11;
    pub const DIRECTION: i32 = 12;
    pub const OPTIONAL_LIVING_ENTITY_REFERENCE: i32 = 13;
    pub const BLOCK_STATE: i32 = 14;
    pub const OPTIONAL_BLOCK_STATE: i32 = 15;
    pub const PARTICLE: i32 = 16;
    pub const PARTICLES: i32 = 17;
    pub const VILLAGER_DATA: i32 = 18;
    pub const OPTIONAL_UNSIGNED_INT: i32 = 19;
    pub const POSE: i32 = 20;
    pub const CAT_VARIANT: i32 = 21;
    pub const CAT_SOUND_VARIANT: i32 = 22;
    pub const COW_VARIANT: i32 = 23;
    pub const COW_SOUND_VARIANT: i32 = 24;
    pub const WOLF_VARIANT: i32 = 25;
    pub const WOLF_SOUND_VARIANT: i32 = 26;
    pub const FROG_VARIANT: i32 = 27;
    pub const PIG_VARIANT: i32 = 28;
    pub const PIG_SOUND_VARIANT: i32 = 29;
    pub const CHICKEN_VARIANT: i32 = 30;
    pub const CHICKEN_SOUND_VARIANT: i32 = 31;
    pub const ZOMBIE_NAUTILUS_VARIANT: i32 = 32;
    pub const OPTIONAL_GLOBAL_POS: i32 = 33;
    pub const PAINTING_VARIANT: i32 = 34;
    pub const SNIFFER_STATE: i32 = 35;
    pub const ARMADILLO_STATE: i32 = 36;
    pub const COPPER_GOLEM_STATE: i32 = 37;
    pub const WEATHERING_COPPER_STATE: i32 = 38;
    pub const VECTOR3: i32 = 39;
    pub const QUATERNION: i32 = 40;
    pub const RESOLVABLE_PROFILE: i32 = 41;
    pub const HUMANOID_ARM: i32 = 42;
    pub const DYE_COLOR: i32 = 43;
}
fn read_value(kind: i32, r: &mut Reader) -> Result<Option<Value>> {
    use serializer::*;
    Ok(Some(match kind {
        BYTE => Value::Byte(r.i8()?),
        INT => Value::Int(r.varint()?),
        LONG => Value::Long(r.varlong()?),
        FLOAT => Value::Float(r.f32()?),
        STRING => Value::String(r.string(32767)?),
        COMPONENT => Value::Text(if ids::quirks().components_as_json {
            crate::adapter::read_legacy_component(r)?
        } else {
            r.nbt_trusted()?
        }),
        OPTIONAL_COMPONENT => Value::OptText(if r.bool()? {
            Some(if ids::quirks().components_as_json {
                crate::adapter::read_legacy_component(r)?
            } else {
                r.nbt_trusted()?
            })
        } else {
            None
        }),
        ITEM_STACK => Value::Item(Slot::read(r)?),
        BOOLEAN => Value::Bool(r.bool()?),
        ROTATIONS | VECTOR3 => Value::Floats(vec![r.f32()?, r.f32()?, r.f32()?]),
        QUATERNION => Value::Floats(vec![r.f32()?, r.f32()?, r.f32()?, r.f32()?]),
        BLOCK_POS => Value::Pos(crate::buf::Pos::read(r)?),
        OPTIONAL_BLOCK_POS => Value::OptPos(if r.bool()? {
            Some(crate::buf::Pos::read(r)?)
        } else {
            None
        }),
        OPTIONAL_LIVING_ENTITY_REFERENCE => {
            Value::OptUuid(if r.bool()? { Some(r.uuid()?) } else { None })
        }
        OPTIONAL_GLOBAL_POS => Value::OptGlobalPos(if r.bool()? {
            Some(crate::packets::play::GlobalPos::read(r)?)
        } else {
            None
        }),
        // VillagerData: type, profession and level.
        VILLAGER_DATA => Value::Ids(vec![r.varint()?, r.varint()?, r.varint()?]),
        WOLF_VARIANT if ids::quirks().wolf_variant_holder => {
            let holder = r.varint()?;
            if holder <= 0 {
                return Err(crate::Error::new(
                    "inline legacy wolf variant is unsupported",
                ));
            }
            Value::Id(holder - 1)
        }
        PAINTING_VARIANT if ids::quirks().components_before_1_21 => {
            // 1.21 changed this bare registry id into a registry-or-inline holder (id + 1).
            let id = r.varint()?;
            Value::Id(
                id.checked_add(1)
                    .filter(|_| id >= 0)
                    .ok_or_else(|| crate::Error::new("invalid legacy variant id"))?,
            )
        }
        PAINTING_VARIANT if !ids::quirks().components_before_1_21 => {
            // A holder (id + 1); 0 is a direct variant whose inline payload this
            // reader does not model — refuse it like the legacy wolf case instead
            // of misreading the payload as further entries.
            let holder = r.varint()?;
            if holder <= 0 {
                return Err(crate::Error::new("inline painting variant is unsupported"));
            }
            Value::Id(holder)
        }
        // VarInt-encoded: direction, block states, optional ints, pose, the
        // holder-registry variants (cat to zombie nautilus, painting) and the
        // enum states (sniffer to weathering copper), arm, dye.
        // Block states as an older server numbers them (the optional one sends air, 0, for none).
        BLOCK_STATE | OPTIONAL_BLOCK_STATE => Value::Id(ids::block_state(r.varint()?)),
        DIRECTION
        | OPTIONAL_UNSIGNED_INT
        | POSE
        | CAT_VARIANT..=ZOMBIE_NAUTILUS_VARIANT
        | PAINTING_VARIANT..=WEATHERING_COPPER_STATE
        | HUMANOID_ARM
        | DYE_COLOR => Value::Id(r.varint()?),
        PARTICLE => Value::Particle(Particle::read(r)?),
        RESOLVABLE_PROFILE => Value::Profile(read_profile(r)?),
        PARTICLES => {
            let n = r.count(65536)?;
            let mut list = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut list, n);
                list.push(Particle::read(r)?);
            }
            Value::Particles(list)
        }
        _ => return Ok(None),
    }))
}
/// The length, in bytes, of the entity data value that starts at `bytes[0]`.
///
/// `kind` is a serializer id from [`serializer`], the kind [`EntityData::read`] yields for an entry
/// after the version's id mapping. The value is decoded by the same reader [`EntityData::read`]
/// uses, so the length includes the version quirks active on this thread. Bytes after the value are
/// ignored.
///
/// Returns `None` when `bytes` ends before the value does, when the value is malformed, and when
/// `kind` is a serializer this reader does not decode. The cases are not told apart.
pub fn value_len(kind: i32, bytes: &[u8]) -> Option<usize> {
    let mut r = Reader::new(bytes);
    match read_value(kind, &mut r) {
        Ok(Some(_)) => Some(r.position()),
        _ => None,
    }
}
/// A text component as written on this thread: as JSON before 1.20.3
/// (`components_as_json`, the read side's mirror), as NBT otherwise. A tag
/// with no JSON form goes as an empty component.
fn write_component(t: &Tag, w: &mut Writer) {
    if ids::quirks_written().components_as_json {
        let json = horizon_core::json_nbt::tag_to_json(t).map(|mut v| {
            style_flags_to_bools(&mut v);
            v.to_string()
        });
        w.string(&json.unwrap_or_else(|_| "\"\"".to_string()));
    } else {
        w.nbt(t);
    }
}

/// The legacy component decoder reads style flags only from JSON booleans
/// (a numeric `1` is false there), while `tag_to_json` renders NBT bytes as
/// numbers: restate the flags as booleans, recursively (nested components
/// included), leaving other numeric fields alone.
fn style_flags_to_bools(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
                ) && let Some(n) = v.as_f64()
                {
                    *v = serde_json::Value::Bool(n != 0.0);
                }
                style_flags_to_bools(v);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                style_flags_to_bools(item);
            }
        }
        _ => {}
    }
}

fn write_value(v: &Value, w: &mut Writer) {
    match v {
        Value::Byte(b) => w.i8(*b),
        Value::Int(i) | Value::Id(i) => w.varint(*i),
        Value::Ids(ids) => ids.iter().for_each(|i| w.varint(*i)),
        Value::Long(l) => w.varlong(*l),
        Value::Float(f) => w.f32(*f),
        Value::String(s) => w.string(s),
        Value::VillagerType(name) => w.string(name.as_deref().unwrap_or_default()),
        Value::Text(t) => write_component(t, w),
        Value::OptText(t) => {
            w.bool(t.is_some());
            if let Some(t) = t {
                write_component(t, w);
            }
        }
        Value::Item(s) => Slot::write(s, w),
        Value::Bool(b) => w.bool(*b),
        Value::Floats(f) => f.iter().for_each(|f| w.f32(*f)),
        Value::Pos(p) => crate::buf::Pos::write(p, w),
        Value::OptPos(p) => {
            w.bool(p.is_some());
            if let Some(p) = p {
                crate::buf::Pos::write(p, w);
            }
        }
        Value::OptUuid(u) => {
            w.bool(u.is_some());
            if let Some(u) = u {
                w.uuid(*u);
            }
        }
        Value::OptGlobalPos(g) => {
            w.bool(g.is_some());
            if let Some(g) = g {
                crate::packets::play::GlobalPos::write(g, w);
            }
        }
        Value::Particle(p) => p.write(w),
        Value::Particles(list) => {
            w.varint(list.len() as i32);
            list.iter().for_each(|p| p.write(w));
        }
        Value::Profile(p) => write_profile(p, w),
    }
}

/// `EntityDataSerializers.OPTIONAL_UNSIGNED_INT_CODEC.encode`: Java writes
/// `value.orElse(-1) + 1` as a VarInt, in wrapping `int` arithmetic, so the
/// wire value is 0 for none and the value plus one otherwise. An id of -1
/// (the bit pattern `u32::MAX`) wraps to the wire value 0 and reads back as
/// none, exactly as vanilla loses it.
pub fn encode_optional_unsigned_int(value: Option<i32>) -> i32 {
    value.map_or(0, |v| v.wrapping_add(1))
}

/// The codec's decode: wire 0 is none, anything else is the value minus one,
/// wrapping — so wire `i32::MIN` (written for the value `i32::MAX`) reads
/// back as `i32::MAX`, and wire -1 as -2.
pub fn decode_optional_unsigned_int(wire: i32) -> Option<i32> {
    (wire != 0).then(|| wire.wrapping_sub(1))
}

/// (index, serializer id, value) entries.
pub struct EntityData;
impl Codec<Vec<(u8, i32, Value)>> for EntityData {
    fn read(r: &mut Reader) -> Result<Vec<(u8, i32, Value)>> {
        let mut out = Vec::new();
        loop {
            let index = r.u8()?;
            if index == 0xFF {
                return Ok(out);
            }
            let wire_kind = r.varint()?;
            if wire_kind == 16 && ids::quirks().shoulder_parrots_as_nbt {
                // Player.DATA_SHOULDER_LEFT/RIGHT: only parrots occupy shoulders in vanilla. 1.21.9
                // replaced their entity NBT with an optional Parrot.Variant (0 = absent, id + 1).
                let tag = r.nbt()?;
                let parrot = matches!(tag.get("id"), Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:parrot");
                let variant = match tag.get("Variant") {
                    Some(Tag::Int(id)) if (0..5).contains(id) => *id,
                    _ => 0,
                };
                out.push((
                    index,
                    serializer::OPTIONAL_UNSIGNED_INT,
                    Value::Id(if parrot { variant + 1 } else { 0 }),
                ));
                continue;
            }
            let kind = ids::entity_data_serializer(wire_kind);
            if index == HORIZON_VILLAGER_TYPE && kind == serializer::STRING {
                // Resource identifiers use only ASCII, so the regular STRING limit
                // also bounds the number of bytes here.
                let len = r.count(32767)?;
                let name = std::str::from_utf8(r.bytes(len)?)
                    .map_err(|_| crate::Error::new("villager type is not UTF-8"))?;
                out.push((
                    index,
                    kind,
                    Value::VillagerType((!name.is_empty()).then(|| Arc::from(name))),
                ));
                continue;
            }
            match read_value(kind, r)? {
                Some(v) => out.push((index, kind, v)),
                None => {
                    r.rest();
                    return Ok(out);
                }
            }
        }
    }
    fn write(v: &Vec<(u8, i32, Value)>, w: &mut Writer) {
        for (index, kind, value) in v {
            // Written for an older client: its serializer ids, and nothing it has no serializer for.
            let wire = match ids::active() {
                // A player's shoulder parrot for 1.21.8 and older: the compound tag that serializer 16 reads.
                Some((_, ids::Way::Down))
                    if matches!(*index, SHOULDER_LEFT_MARK | SHOULDER_RIGHT_MARK) =>
                {
                    w.u8(if *index == SHOULDER_LEFT_MARK { 19 } else { 20 });
                    w.varint(COMPOUND_TAG_ID);
                    w.nbt(&shoulder_parrot(value));
                    continue;
                }
                Some((ids, ids::Way::Down)) => match ids.entity_data_serializer.down(*kind) {
                    Some(wire) => wire,
                    None => continue,
                },
                _ => *kind,
            };
            w.u8(*index);
            w.varint(wire);
            write_value(value, w);
        }
        w.u8(0xFF);
    }
}

/// ItemEntity.DATA_ITEM (after the eight Entity data entries).
pub const ITEM_ENTITY_ITEM: u8 = 8;

/// Player.DATA_SHOULDER_LEFT and DATA_SHOULDER_RIGHT are 19 and 20 in the pinned layout. Through 1.21.8 a client reads
/// them as compound tags (serializer 16), so step_1_21_8 moves them to these indexes, which no entity data reaches, and
/// [`EntityData::write`] writes each one as that compound. Until then the value stays an optional variant, which is
/// what the pinned encoder and decoder between the two steps read.
pub const SHOULDER_LEFT_MARK: u8 = 0xFE;
pub const SHOULDER_RIGHT_MARK: u8 = 0xFD;
/// COMPOUND_TAG's serializer id through 1.21.8: 16 in the registration orders of 1.20.2, 1.20.4, 1.21.4 and 1.21.8.
const COMPOUND_TAG_ID: i32 = 16;

/// The compound 1.21.8 reads a shoulder parrot as, from its optional variant (`Value::Id`: 0 for none, else the variant
/// plus one): `{id: "minecraft:parrot", Variant: variant}`, or an empty compound for none.
fn shoulder_parrot(value: &Value) -> Tag {
    match value {
        Value::Id(variant) if *variant > 0 => Tag::compound([
            ("id", Tag::String("minecraft:parrot".into())),
            ("Variant", Tag::Int(*variant - 1)),
        ]),
        _ => Tag::Compound(Default::default()),
    }
}

/// Horizon-only STRING entry carrying a villager or zombie villager's custom outfit
/// name. An empty string drops the override; the normal VillagerData still carries a
/// vanilla type. Keep it below both shoulder markers and off non-Horizon connections.
pub const HORIZON_VILLAGER_TYPE: u8 = 0xFC;

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for Value {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Byte(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Int(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Long(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Float(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::String(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Text(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::OptText(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Item(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Bool(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Floats(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Pos(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::OptPos(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::OptUuid(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::OptGlobalPos(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Id(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Ids(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::VillagerType(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Particle(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Particles(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Profile(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for Profile {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            name,
            uuid,
            properties,
            body,
            cape,
            elytra,
            slim,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(name))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(uuid))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(properties))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(body))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(cape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(elytra))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(slim))
    }
}
impl crate::retained::OwnedHeap for Particle {
    fn owned_heap_bytes(&self) -> usize {
        let Self { id, data } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(id))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(data))
    }
}
impl crate::retained::OwnedHeap for ParticleData {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::State(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Color(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::ColorScale(field_0, field_1) => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_1)),
            Self::ColorScale2(field_0, field_1, field_2) => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_1))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_2)),
            Self::ColorPower(field_0, field_1) => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_1)),
            Self::Scalar(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Delay(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Trail(field_0, field_1, field_2) => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_1))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_2)),
            Self::Item(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Geyser(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::GeyserBase(field_0, field_1) => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_1)),
            Self::Vibration { source, ticks } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(source))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(ticks)),
            Self::Mod(field_0) | Self::ModData(field_0, _) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for PositionSource {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Block(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Entity { id, y_offset } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(id))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(y_offset)),
        }
    }
}
impl crate::retained::OwnedHeap for EntityData {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_painting_holder_is_refused_not_misread() {
        let mut w = Writer::new();
        w.u8(5);
        w.varint(serializer::PAINTING_VARIANT);
        w.varint(6);
        w.u8(0xFF);
        let values = EntityData::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(values, [(5, serializer::PAINTING_VARIANT, Value::Id(6))]);
        let mut w = Writer::new();
        w.u8(5);
        w.varint(serializer::PAINTING_VARIANT);
        w.varint(0);
        w.varint(3);
        w.u8(0xFF);
        let mut r = Reader::new(&w.data);
        assert!(EntityData::read(&mut r).is_err());
        // Rejected at the holder itself (the old path read on into the payload):
        // the trailing bytes are still unread.
        assert_eq!(r.remaining(), 2);
    }

    #[test]
    fn an_optional_global_pos_round_trips_without_truncating_the_rest() {
        let values = vec![
            (
                5,
                serializer::OPTIONAL_GLOBAL_POS,
                Value::OptGlobalPos(Some(crate::packets::play::GlobalPos {
                    dimension: "minecraft:overworld".into(),
                    pos: [1, 2, 3],
                })),
            ),
            (
                6,
                serializer::OPTIONAL_GLOBAL_POS,
                Value::OptGlobalPos(None),
            ),
            (7, serializer::INT, Value::Int(42)),
        ];
        let mut w = Writer::new();
        EntityData::write(&values, &mut w);
        let back = EntityData::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(back, values);
    }

    #[test]
    fn an_old_particle_with_no_pinned_counterpart_is_refused() {
        use crate::adapter::{ServerVersion, ids::Way};
        let _up = ids::renumbering(ServerVersion::V1_20_3.ids().unwrap(), Way::Up);
        let missing = (0..200)
            .find(|&id| !matches!(id, 0 | 21) && ids::particle(id) < 0)
            .unwrap();
        // A name-like tail: read as a mod particle's name before.
        let mut w = Writer::new();
        w.varint(missing);
        w.string("minecraft:flame");
        assert!(Particle::read(&mut Reader::new(&w.data)).is_err());
    }

    #[test]
    fn an_older_client_is_written_its_own_serializer_ids_and_none_it_lacks() {
        use crate::adapter::{ServerVersion, ids::Way};
        use crate::buf::Codec;
        let ids = ServerVersion::V1_21_11.ids().unwrap();
        let profile = Value::Profile(Profile {
            name: Some("npc".into()),
            uuid: Some(7),
            ..Default::default()
        });
        let data = vec![
            (2u8, serializer::POSE, Value::Id(0)),
            (17u8, serializer::RESOLVABLE_PROFILE, profile),
            (18u8, serializer::CAT_SOUND_VARIANT, Value::Id(0)),
        ];
        let mut w = Writer::new();
        {
            let _down = crate::adapter::ids::renumbering(ids, Way::Down);
            EntityData::write(&data, &mut w);
        }
        // 1.21.11: pose 20 as pinned, the profile serializer 37 (pinned 41), no cat sound variant
        let mut r = Reader::new(&w.data);
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (2, 20));
        r.varint().unwrap();
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (17, 37));
        let back = {
            let _up = crate::adapter::ids::renumbering(ids, Way::Up);
            EntityData::read(&mut Reader::new(&w.data)).unwrap()
        };
        assert_eq!(back.len(), 2);
        assert_eq!(back[1].1, serializer::RESOLVABLE_PROFILE);
    }

    #[test]
    fn a_shoulder_parrot_is_written_as_the_compound_1_21_8_reads() {
        use crate::adapter::{ServerVersion, ids::Way};
        let data = vec![
            (
                SHOULDER_LEFT_MARK,
                serializer::OPTIONAL_UNSIGNED_INT,
                Value::Id(2),
            ),
            (
                SHOULDER_RIGHT_MARK,
                serializer::OPTIONAL_UNSIGNED_INT,
                Value::Id(0),
            ),
        ];
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
            EntityData::write(&data, &mut w);
        }
        // Left: index 19, serializer 16, then the compound with its keys in order (Variant before id): Variant 1
        // (the variant 2 less one), id "minecraft:parrot" (16 bytes), and the end tag. Right: index 20, serializer
        // 16, an empty compound (its end tag only).
        let mut want: Vec<u8> = vec![19, 16, 0x0a, 0x03, 0x00, 0x07];
        want.extend_from_slice(b"Variant");
        want.extend_from_slice(&[0, 0, 0, 1, 0x08, 0x00, 0x02]);
        want.extend_from_slice(b"id");
        want.extend_from_slice(&[0x00, 0x10]);
        want.extend_from_slice(b"minecraft:parrot");
        want.extend_from_slice(&[0x00, 20, 16, 0x0a, 0x00, 0xff]);
        assert_eq!(w.data, want);
    }

    #[test]
    fn vanilla_vibration_sources_cross_the_identifier_boundary() {
        use crate::adapter::{ServerVersion, ids::Way};
        // Actual ParticleOptions writers in the official 1.20.2 and 1.20.3 jars.
        for (version, block, entity) in [
            (
                ServerVersion::V1_20_2,
                "290f6d696e6563726166743a626c6f636b0000007fffffd04007",
                "29106d696e6563726166743a656e74697479ac023f40000009",
            ),
            (
                ServerVersion::V1_20_3,
                "2b000000007fffffd04007",
                "2b01ac023f40000009",
            ),
        ] {
            for (wire, source, ticks) in [
                (block, PositionSource::Block([1, 64, -3]), 7),
                (
                    entity,
                    PositionSource::Entity {
                        id: 300,
                        y_offset: 0.75,
                    },
                    9,
                ),
            ] {
                let mut bytes: Vec<u8> = (0..wire.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&wire[i..i + 2], 16).unwrap())
                    .collect();
                bytes.push(99);
                let mut r = Reader::new(&bytes);
                let p = {
                    let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
                    Particle::read(&mut r).unwrap()
                };
                assert_eq!(p.id, 59);
                assert_eq!(p.data, Some(ParticleData::Vibration { source, ticks }));
                assert_eq!(r.u8().unwrap(), 99);
                let mut w = Writer::new();
                p.write(&mut w);
                assert_eq!(Particle::read(&mut Reader::new(&w.data)).unwrap(), p);
            }
        }
    }

    #[test]
    fn a_vibration_particle_writes_its_source_identifier_for_1_20_2() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_20_2.ids().unwrap();
        let particle = Particle {
            id: 59,
            data: Some(ParticleData::Vibration {
                source: PositionSource::Block([1, 2, 3]),
                ticks: 20,
            }),
        };
        // As a 1.20.2 peer holds it: vibration is particle 41 there (59 pinned).
        let mut wire_particle = particle.clone();
        wire_particle.id = 41;
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            wire_particle.write(&mut w);
        }
        // The source kind goes as its identifier, not a VarInt.
        let text = b"minecraft:block";
        assert!(
            w.data.windows(text.len()).any(|win| win == text),
            "{:?}",
            w.data
        );
        let _up = ids::renumbering(old, Way::Up);
        assert_eq!(Particle::read(&mut Reader::new(&w.data)).unwrap(), particle);
    }

    #[test]
    fn a_text_component_writes_as_json_for_1_20_2() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_20_2.ids().unwrap();
        let tag = Tag::compound([
            ("text", Tag::String("hi".into())),
            ("bold", Tag::Byte(1)),
            (
                "extra",
                Tag::List(vec![Tag::compound([
                    ("text", Tag::String("x".into())),
                    ("italic", Tag::Byte(1)),
                ])]),
            ),
        ]);
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            write_value(&Value::Text(tag.clone()), &mut w);
        }
        let mut r = Reader::new(&w.data);
        let text = r.string(32767).unwrap();
        assert!(text.contains("\"text\":\"hi\""), "{text}");
        assert!(text.contains("\"bold\":true"), "{text}");
        assert!(text.contains("\"italic\":true"), "{text}");
        assert_eq!(r.remaining(), 0);
        let _up = ids::renumbering(old, Way::Up);
        let back = read_value(serializer::COMPONENT, &mut Reader::new(&w.data)).unwrap();
        assert_eq!(back, Some(Value::Text(tag)));
    }

    #[test]
    fn vanilla_variant_wire_ids_survive_the_holder_boundaries() {
        use crate::adapter::{ServerVersion, ids::Way};
        // The real vanilla EntityDataSerializers encode registry slot 2 as these bytes.
        // Painting changes in 1.21; wolf changes in 1.21 and back in 1.21.5. Cat/frog stay bare.
        for (version, painting, wolf) in [
            (ServerVersion::V1_20_6, 2, 2),
            (ServerVersion::V1_21_1, 3, 3),
            (ServerVersion::V1_21_3, 3, 3),
            (ServerVersion::V1_21_4, 3, 3),
            (ServerVersion::V1_21_5, 3, 2),
            (ServerVersion::V1_21_8, 3, 2),
            (ServerVersion::V1_21_10, 3, 2),
        ] {
            for (kind, wire, expected) in [
                (serializer::PAINTING_VARIANT, painting, 3),
                (serializer::WOLF_VARIANT, wolf, 2),
                (serializer::CAT_VARIANT, 2, 2),
                (serializer::FROG_VARIANT, 2, 2),
            ] {
                let wire = [wire, 99];
                let mut r = Reader::new(&wire);
                let value = {
                    let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
                    read_value(kind, &mut r).unwrap()
                };
                assert_eq!(value, Some(Value::Id(expected)), "{version:?}, {kind}");
                assert_eq!(r.u8().unwrap(), 99);
            }
        }
        let _up = ids::renumbering(ServerVersion::V1_21_1.ids().unwrap(), Way::Up);
        assert!(read_value(serializer::WOLF_VARIANT, &mut Reader::new(&[0, 99])).is_err());
    }

    #[test]
    fn legacy_entity_effect_markers_leave_the_next_field_and_survive_pinned_roundtrip() {
        use crate::adapter::{ServerVersion, ids::Way};
        for (raw, marker) in [
            (0, LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID),
            (21, LEGACY_ENTITY_EFFECT_PARTICLE_ID),
        ] {
            let data = [raw, 99];
            let mut r = Reader::new(&data);
            let particle = {
                let _up = ids::renumbering(ServerVersion::V1_20_3.ids().unwrap(), Way::Up);
                Particle::read(&mut r).unwrap()
            };
            assert_eq!(
                particle,
                Particle {
                    id: marker,
                    data: None
                }
            );
            assert_eq!(r.u8().unwrap(), 99);
            let mut w = Writer::new();
            particle.write(&mut w);
            let mut r = Reader::new(&w.data);
            assert_eq!(Particle::read(&mut r).unwrap(), particle);
            assert_eq!(r.remaining(), 0);
        }
    }

    #[test]
    fn dust_is_written_with_float_colors_for_a_client_before_1_21_2() {
        use crate::adapter::{ServerVersion, ids::Way};
        let ids = ServerVersion::V1_21_1.ids().unwrap();
        let dust = Particle {
            id: 13,
            data: Some(ParticleData::ColorScale(0xFFFF_8000u32 as i32, 1.5)),
        };
        let mut w = Writer::new();
        {
            let _down = crate::adapter::ids::renumbering(ids, Way::Down);
            dust.write(&mut w);
        }
        let mut r = Reader::new(&w.data);
        r.varint().unwrap();
        assert_eq!(
            [r.f32().unwrap(), r.f32().unwrap(), r.f32().unwrap()],
            [1.0, 128.0 / 255.0, 0.0]
        );
        assert_eq!(r.f32().unwrap(), 1.5);
        assert_eq!(r.remaining(), 0);
        // read back as 1.21.1 data: the same color
        let back = {
            let _up = crate::adapter::ids::renumbering(ids, Way::Up);
            Particle::read(&mut Reader::new(&w.data)).unwrap()
        };
        assert_eq!(
            back.data,
            Some(ParticleData::ColorScale(0xFFFF_8000u32 as i32, 1.5))
        );
    }

    #[test]
    fn dust_transition_keeps_each_release_scale_position() {
        use crate::adapter::{ServerVersion, ids::Way};
        // Actual DustColorTransitionOptions layouts: RGB,scale,RGB in765; RGB,RGB,scale in766.
        for (version, raw, floats) in [
            (
                ServerVersion::V1_20_3,
                15,
                [0.25, 0.5, 0.75, 2.0, 1.0, 0.0, 0.5],
            ),
            (
                ServerVersion::V1_20_6,
                14,
                [0.25, 0.5, 0.75, 1.0, 0.0, 0.5, 2.0],
            ),
        ] {
            let mut w = Writer::new();
            w.varint(raw);
            for value in floats {
                w.f32(value);
            }
            w.u8(99);
            let mut r = Reader::new(&w.data);
            let particle = {
                let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
                Particle::read(&mut r).unwrap()
            };
            assert_eq!(
                particle.data,
                Some(ParticleData::ColorScale2(
                    0xff3f7fbfu32 as i32,
                    0xffff007fu32 as i32,
                    2.0
                ))
            );
            assert_eq!(r.u8().unwrap(), 99);
            assert_eq!(r.remaining(), 0);
        }
    }

    #[test]
    fn older_simple_particle_defaults_do_not_consume_the_next_field() {
        use crate::adapter::{ServerVersion, ids::Way};
        for version in [
            ServerVersion::V1_20_6,
            ServerVersion::V1_21_1,
            ServerVersion::V1_21_3,
            ServerVersion::V1_21_4,
            ServerVersion::V1_21_5,
            ServerVersion::V1_21_6,
            ServerVersion::V1_21_8,
        ] {
            let ids = version.ids().unwrap();
            for (pinned, expected) in [
                (particle_type::DRAGON_BREATH, ParticleData::Scalar(1.0)),
                (particle_type::EFFECT, ParticleData::ColorPower(-1, 1.0)),
                (
                    particle_type::INSTANT_EFFECT,
                    ParticleData::ColorPower(-1, 1.0),
                ),
                (particle_type::FLASH, ParticleData::Color(-1)),
            ] {
                let mut w = Writer::new();
                w.varint(ids.particle_type.down(pinned).unwrap());
                w.u8(99);
                let mut r = Reader::new(&w.data);
                let particle = {
                    let _up = ids::renumbering(ids, Way::Up);
                    Particle::read(&mut r).unwrap()
                };
                assert_eq!(particle.data, Some(expected));
                assert_eq!(r.u8().unwrap(), 99);
            }
        }
    }

    /// `read` fills in defaults for these four when an older layout has no options, so `write` must leave them out
    /// again for such a client (an explosion's particle is read and written back in the client's layout).
    #[test]
    fn a_particle_without_options_in_an_older_layout_is_written_without_them() {
        use crate::adapter::{ServerVersion, ids::Way};
        let ids = ServerVersion::V1_21_8.ids().unwrap();
        for (id, data) in [
            (particle_type::DRAGON_BREATH, ParticleData::Scalar(1.0)),
            (particle_type::EFFECT, ParticleData::ColorPower(-1, 1.0)),
            (
                particle_type::INSTANT_EFFECT,
                ParticleData::ColorPower(-1, 1.0),
            ),
            (particle_type::FLASH, ParticleData::Color(-1)),
        ] {
            let particle = Particle {
                id,
                data: Some(data),
            };
            let mut older = Writer::new();
            {
                let _down = ids::renumbering(ids, Way::Down);
                particle.write(&mut older);
            }
            let mut plain = Writer::new();
            Particle { id, data: None }.write(&mut plain);
            assert_eq!(older.data, plain.data, "pinned {id}");
            // Without an older layout the options stay.
            let mut pinned = Writer::new();
            particle.write(&mut pinned);
            assert!(pinned.data.len() > plain.data.len(), "pinned {id}");
        }
    }

    #[test]
    fn old_float_dust_colours_become_argb_without_reading_past_the_option() {
        use crate::adapter::{ServerVersion, ids::Way};
        let ids = ServerVersion::V1_21_1.ids().unwrap();
        let mut w = Writer::new();
        w.varint(ids.particle_type.down(22).unwrap());
        for f in [0.25, 0.5, 0.75, 1.0, 0.0, 0.5, 2.0] {
            w.f32(f);
        }
        w.u8(99);
        let mut r = Reader::new(&w.data);
        let p = {
            let _up = ids::renumbering(ids, Way::Up);
            Particle::read(&mut r).unwrap()
        };
        assert_eq!(
            p.data,
            Some(ParticleData::ColorScale2(
                0xff3f7fbf_u32 as i32,
                0xffff007f_u32 as i32,
                2.0
            ))
        );
        assert_eq!(r.u8().unwrap(), 99);
    }

    #[test]
    fn round_trips_and_stops_at_unknown_serializers() {
        let entries = vec![
            (0u8, serializer::BYTE, Value::Byte(0x02)),
            (1, serializer::INT, Value::Int(300)),
            (2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)),
            (6, serializer::POSE, Value::Id(5)),
            (
                8,
                serializer::ITEM_STACK,
                Value::Item(Some(Stack::new(3, 12))),
            ),
        ];
        let mut w = Writer::new();
        EntityData::write(&entries, &mut w);
        assert_eq!(*w.data.last().unwrap(), 0xFF);
        assert_eq!(
            EntityData::read(&mut Reader::new(&w.data)).unwrap(),
            entries
        );
        // Serializer 200 is unknown: the list stops there, earlier entries kept.
        let mut bytes = vec![0, 0, 7, 9, 200, 1, 2, 3];
        bytes.push(0xFF);
        let read = EntityData::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(read, vec![(0, 0, Value::Byte(7))]);
        // A block particle decodes fully and round-trips.
        let entries = vec![(
            10u8,
            serializer::PARTICLE,
            Value::Particle(Particle {
                id: 1,
                data: Some(ParticleData::State(2)),
            }),
        )];
        let mut w = Writer::new();
        EntityData::write(&entries, &mut w);
        assert_eq!(
            EntityData::read(&mut Reader::new(&w.data)).unwrap(),
            entries
        );
    }

    /// Vanilla 26.3 `OPTIONAL_UNSIGNED_INT_CODEC`: encode is
    /// `value.orElse(-1) + 1`, decode is `v - 1` unless `v` is 0, both in
    /// wrapping Java `int` arithmetic. Over entity ids (read as the same
    /// 32 bits): `0x7FFF_FFFF` wraps to wire `i32::MIN`, `0x8000_0000` stays
    /// high-bit, and `u32::MAX` (Java -1) wraps to wire 0, which decodes
    /// back to none — vanilla loses that one id, and so does this.
    #[test]
    fn optional_unsigned_int_wraps_like_vanilla() {
        for (id, wire) in [
            (0u32, 1),
            (42, 43),
            (0x7FFF_FFFF, i32::MIN),
            (0x8000_0000, 0x8000_0001u32 as i32),
            (0xFFFF_FFFE, -1),
            (u32::MAX, 0),
        ] {
            let encoded = encode_optional_unsigned_int(Some(id as i32));
            assert_eq!(encoded, wire, "{id:#010x}");
            let expected = (id != u32::MAX).then_some(id);
            assert_eq!(
                decode_optional_unsigned_int(encoded).map(|v| v as u32),
                expected,
                "{id:#010x}"
            );
            // The wire value itself survives the VarInt codec bit-exactly.
            let mut w = Writer::new();
            w.varint(encoded);
            assert_eq!(Reader::new(&w.data).varint().unwrap(), wire, "{id:#010x}");
        }
        assert_eq!(encode_optional_unsigned_int(None), 0);
        assert_eq!(decode_optional_unsigned_int(0), None);
    }

    /// `EntityDataSerializers.VECTOR3` and `QUATERNION`
    /// (`FriendlyByteBuf.writeVector3f`, `writeQuaternion`): three or four
    /// big-endian floats.
    #[test]
    fn vectors_and_quaternions_are_big_endian_floats() {
        use std::f32::consts::FRAC_1_SQRT_2;
        let entries = vec![
            (
                11u8,
                serializer::VECTOR3,
                Value::Floats(vec![1.0, -2.0, 0.25]),
            ),
            (
                13,
                serializer::QUATERNION,
                Value::Floats(vec![0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2]),
            ),
        ];
        let mut w = Writer::new();
        EntityData::write(&entries, &mut w);
        #[rustfmt::skip]
        let bytes = [
            11, 39, 0x3F, 0x80, 0, 0, 0xC0, 0, 0, 0, 0x3E, 0x80, 0, 0,
            13, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0x3F, 0x35, 0x04, 0xF3, 0x3F, 0x35, 0x04, 0xF3,
            0xFF,
        ];
        assert_eq!(w.data, bytes);
        assert_eq!(EntityData::read(&mut Reader::new(&bytes)).unwrap(), entries);
    }

    /// Every particle data shape (26.4 codecs) round-trips, and a PARTICLES
    /// list is a VarInt count then each particle, so the entry after it
    /// still decodes.
    #[test]
    fn particles_round_trip() {
        let all = [
            (1, Some(ParticleData::State(2))),
            (7, Some(ParticleData::Geyser(5))),
            (8, Some(ParticleData::GeyserBase(3, 0.5))),
            (15, Some(ParticleData::Scalar(1.0))),
            (21, Some(ParticleData::ColorScale(0xff0000, 1.5))),
            (22, Some(ParticleData::ColorScale2(1, 2, 0.75))),
            (23, Some(ParticleData::ColorPower(-1, 2.0))),
            (28, Some(ParticleData::Color(0x7f00ff00))),
            (
                58,
                Some(ParticleData::Item(Stack {
                    item: 42,
                    count: 3,
                    added: Vec::new(),
                    removed: vec![7],
                    wire: Default::default(),
                })),
            ),
            // A native mod's type: the sentinel id, then the namespaced name.
            (
                MOD_PARTICLE_ID,
                Some(ParticleData::Mod("mymod:spark".to_owned())),
            ),
            // The same with its four numbers: a layout of its own, past the name-only one.
            (
                MOD_PARTICLE_DATA_ID,
                Some(ParticleData::ModData(
                    "mymod:spark".to_owned(),
                    [0.25, -1.5, 3.0, 0.0],
                )),
            ),
            (
                59,
                Some(ParticleData::Vibration {
                    source: PositionSource::Block([-12, 64, 300]),
                    ticks: 20,
                }),
            ),
            (
                59,
                Some(ParticleData::Vibration {
                    source: PositionSource::Entity {
                        id: 99,
                        y_offset: 1.25,
                    },
                    ticks: 8,
                }),
            ),
            (60, Some(ParticleData::Trail([1.5, -2.0, 3.25], 9, 40))),
            (115, Some(ParticleData::Delay(6))),
            (0, None),
        ]
        .map(|(id, data)| Particle { id, data });
        let mut entries: Vec<_> = all
            .iter()
            .map(|p| (10u8, serializer::PARTICLE, Value::Particle(p.clone())))
            .collect();
        entries.push((11, serializer::PARTICLES, Value::Particles(all.to_vec())));
        entries.push((12, serializer::BYTE, Value::Byte(4)));
        let mut w = Writer::new();
        EntityData::write(&entries, &mut w);
        assert_eq!(
            EntityData::read(&mut Reader::new(&w.data)).unwrap(),
            entries
        );
        // Wire shape: an empty list is one 0 byte, then the next entry.
        let bytes = [11, serializer::PARTICLES as u8, 0, 12, 0, 4, 0xFF];
        assert_eq!(
            EntityData::read(&mut Reader::new(&bytes)).unwrap(),
            vec![
                (11, serializer::PARTICLES, Value::Particles(Vec::new())),
                (12, serializer::BYTE, Value::Byte(4)),
            ]
        );
    }

    /// RESOLVABLE_PROFILE (a mannequin's DATA_PROFILE): both ResolvableProfile
    /// contents round-trip, and an entry after it still decodes.
    #[test]
    fn resolvable_profile_round_trips() {
        use crate::packets::login::Property;
        let full = Profile {
            name: Some("Gommunity".into()),
            uuid: Some(0x0123_4567_89AB_CDEF_0123_4567_89AB_CDEF),
            properties: vec![Property {
                name: "textures".into(),
                value: "e30=".into(),
                signature: Some("sig".into()),
            }],
            body: Some("minecraft:entity/player/wide/steve".into()),
            cape: None,
            elytra: None,
            slim: Some(false),
        };
        let partial = Profile {
            name: Some("Gommunity".into()),
            ..Profile::default()
        };
        let mut w = Writer::new();
        EntityData::write(
            &vec![
                (
                    17,
                    serializer::RESOLVABLE_PROFILE,
                    Value::Profile(full.clone()),
                ),
                (
                    17,
                    serializer::RESOLVABLE_PROFILE,
                    Value::Profile(partial.clone()),
                ),
                (18, serializer::BOOLEAN, Value::Bool(true)),
            ],
            &mut w,
        );
        assert_eq!(
            EntityData::read(&mut Reader::new(&w.data)).unwrap(),
            vec![
                (17, serializer::RESOLVABLE_PROFILE, Value::Profile(full)),
                (17, serializer::RESOLVABLE_PROFILE, Value::Profile(partial)),
                (18, serializer::BOOLEAN, Value::Bool(true)),
            ]
        );
    }

    #[test]
    fn a_legacy_dust_colour_keeps_each_channel_in_its_byte() {
        let colour = |rgb: [f32; 3]| {
            let mut w = Writer::new();
            rgb.iter().for_each(|c| w.f32(*c));
            legacy_rgb(&mut Reader::new(&w.data)).unwrap()
        };
        assert_eq!(colour([1.0, 0.5, 0.0]) as u32, 0xFFFF_7F00);
        // 2.0 * 255 = 510 = 0x1FE: only 0xFE stays in red; -0.5 floors to -128 = 0x80 in green.
        assert_eq!(colour([2.0, -0.5, 0.0]) as u32, 0xFFFE_8000);
    }

    /// Every serializer the reader decodes reports the exact bytes of its value, and ignores what
    /// follows it.
    #[test]
    fn value_len_matches_each_serializer_layout() {
        use serializer::*;
        // (kind, value bytes followed by one trailing byte, length of the value)
        let cases: &[(i32, &[u8], usize)] = &[
            (BYTE, &[0x7F, 0xEE], 1),
            (INT, &[0xAC, 0x02, 0xEE], 2),  // VarInt 300
            (LONG, &[0xAC, 0x02, 0xEE], 2), // VarLong 300
            (FLOAT, &[0, 0, 0, 0, 0xEE], 4),
            (STRING, &[3, b'a', b'b', b'c', 0xEE], 4),
            (COMPONENT, &[8, 0, 2, b'h', b'i', 0xEE], 5), // TAG_String "hi", no root name
            (OPTIONAL_COMPONENT, &[0, 0xEE], 1),
            (ITEM_STACK, &[0, 0xEE], 1), // empty slot
            (BOOLEAN, &[1, 0xEE], 1),
            (ROTATIONS, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE], 12),
            (BLOCK_POS, &[0, 0, 0, 0, 0, 0, 0, 0, 0xEE], 8),
            (OPTIONAL_BLOCK_POS, &[0, 0xEE], 1),
            (OPTIONAL_BLOCK_POS, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE], 9),
            (DIRECTION, &[2, 0xEE], 1),
            (OPTIONAL_LIVING_ENTITY_REFERENCE, &[0, 0xEE], 1),
            (
                OPTIONAL_LIVING_ENTITY_REFERENCE,
                &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE],
                17,
            ),
            (BLOCK_STATE, &[0xAC, 0x02, 0xEE], 2),
            (OPTIONAL_BLOCK_STATE, &[0, 0xEE], 1),
            (PARTICLE, &[0, 0xEE], 1), // ambient_entity_effect, no data
            (PARTICLES, &[0, 0xEE], 1),
            (PARTICLES, &[1, 0, 0xEE], 2),
            (VILLAGER_DATA, &[1, 2, 3, 0xEE], 3),
            (OPTIONAL_UNSIGNED_INT, &[5, 0xEE], 1),
            (POSE, &[5, 0xEE], 1),
            (CAT_VARIANT, &[5, 0xEE], 1),
            (CAT_SOUND_VARIANT, &[5, 0xEE], 1),
            (COW_VARIANT, &[5, 0xEE], 1),
            (COW_SOUND_VARIANT, &[5, 0xEE], 1),
            (WOLF_VARIANT, &[5, 0xEE], 1),
            (WOLF_SOUND_VARIANT, &[5, 0xEE], 1),
            (FROG_VARIANT, &[5, 0xEE], 1),
            (PIG_VARIANT, &[5, 0xEE], 1),
            (PIG_SOUND_VARIANT, &[5, 0xEE], 1),
            (CHICKEN_VARIANT, &[5, 0xEE], 1),
            (CHICKEN_SOUND_VARIANT, &[5, 0xEE], 1),
            (ZOMBIE_NAUTILUS_VARIANT, &[5, 0xEE], 1),
            (OPTIONAL_GLOBAL_POS, &[0, 0xEE], 1),
            (PAINTING_VARIANT, &[5, 0xEE], 1),
            (SNIFFER_STATE, &[5, 0xEE], 1),
            (ARMADILLO_STATE, &[5, 0xEE], 1),
            (COPPER_GOLEM_STATE, &[5, 0xEE], 1),
            (WEATHERING_COPPER_STATE, &[5, 0xEE], 1),
            (VECTOR3, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE], 12),
            (
                QUATERNION,
                &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE],
                16,
            ),
            (RESOLVABLE_PROFILE, &[0, 0, 0, 0, 0, 0, 0, 0, 0xEE], 8),
            (HUMANOID_ARM, &[5, 0xEE], 1),
            (DYE_COLOR, &[5, 0xEE], 1),
        ];
        for &(kind, bytes, expected) in cases {
            assert_eq!(value_len(kind, bytes), Some(expected), "kind {kind}");
        }
    }

    /// An empty payload, a truncated value, a malformed value and an unknown serializer all give
    /// `None`.
    #[test]
    fn value_len_is_none_for_truncated_malformed_or_unknown_values() {
        use serializer::*;
        assert_eq!(value_len(FLOAT, &[]), None);
        assert_eq!(value_len(FLOAT, &[0; 3]), None);
        assert_eq!(value_len(INT, &[0xAC]), None);
        assert_eq!(value_len(STRING, &[3, b'a', b'b']), None);
        assert_eq!(value_len(COMPONENT, &[8]), None);
        assert_eq!(value_len(OPTIONAL_GLOBAL_POS, &[1]), None);
        assert_eq!(value_len(RESOLVABLE_PROFILE, &[1; 8]), None);
        assert_eq!(value_len(200, &[0; 8]), None);
        assert_eq!(value_len(-1, &[0; 8]), None);
    }
}
