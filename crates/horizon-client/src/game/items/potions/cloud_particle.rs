//! The particle an `AreaEffectCloud` draws from its saved `custom_particle`,
//! decoded by the type's own codec (`ParticleTypes.CODEC`); `/particle`
//! decodes its options with the same function.

use horizon_client::items::ItemStack;
use horizon_client::particles::{ParticleOptions, ParticleType};
use horizon_core::nbt::{Compound, Tag};
use mod_api::client::particles::PositionSource;

/// A number tag as a float.
fn tag_f32(tag: &Tag) -> Option<f32> {
    Some(match tag {
        Tag::Byte(v) => f32::from(*v),
        Tag::Short(v) => f32::from(*v),
        Tag::Int(v) => *v as f32,
        Tag::Long(v) => *v as f32,
        Tag::Float(v) => f32::from_bits(*v),
        Tag::Double(v) => f64::from_bits(*v) as f32,
        _ => return None,
    })
}
/// A number tag as a double.
fn tag_f64(tag: &Tag) -> Option<f64> {
    Some(match tag {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(f32::from_bits(*v)),
        Tag::Double(v) => f64::from_bits(*v),
        _ => return None,
    })
}
/// `Vec3.CODEC`: three numbers, as a list (or a byte/int/long array, as
/// `BlockPos` reads its int stream).
fn tag_vec3(tag: Option<&Tag>) -> Option<[f64; 3]> {
    match tag? {
        Tag::ByteArray(values) if values.len() == 3 => {
            Some([0, 1, 2].map(|i| f64::from(values[i])))
        }
        Tag::IntArray(values) if values.len() == 3 => Some([0, 1, 2].map(|i| f64::from(values[i]))),
        Tag::LongArray(values) if values.len() == 3 => Some([0, 1, 2].map(|i| values[i] as f64)),
        Tag::List(l) if l.len() == 3 => {
            let mut pos = [0.0; 3];
            for (slot, value) in pos.iter_mut().zip(l) {
                *slot = tag_f64(value)?;
            }
            Some(pos)
        }
        _ => None,
    }
}
/// A number tag as `Codec.INT` reads it (`Number.intValue`).
fn tag_i32(tag: &Tag) -> Option<i32> {
    Some(match tag {
        Tag::Byte(v) => i32::from(*v),
        Tag::Short(v) => i32::from(*v),
        Tag::Int(v) => *v,
        Tag::Long(v) => *v as i32,
        Tag::Float(v) => f32::from_bits(*v) as i32,
        Tag::Double(v) => f64::from_bits(*v) as i32,
        _ => return None,
    })
}
/// `ExtraCodecs.RGB_COLOR_CODEC` (`floats` 3) or `ARGB_COLOR_CODEC` (4): an
/// int, or a list of exactly that many floats packed through
/// `ARGB.colorFromFloat`; the channels as `ARGB` reads them back. The RGB
/// codec keeps no alpha (opaque).
fn tag_color(tag: Option<&Tag>, floats: usize) -> Option<[f32; 4]> {
    let packed = match tag? {
        Tag::List(l) if l.len() == floats => {
            let mut c = [1.0f32; 4];
            for (slot, value) in c.iter_mut().zip(l) {
                *slot = tag_f32(value)?;
            }
            // ARGB.as8BitChannel, then ARGB.color's byte masks.
            let byte = |f: f32| ((f * 255.0).floor() as i32) & 255;
            byte(c[3]) << 24 | byte(c[0]) << 16 | byte(c[1]) << 8 | byte(c[2])
        }
        Tag::List(_) => return None,
        other => tag_i32(other)?,
    };
    let channel = |shift: i32| ((packed >> shift) & 255) as f32 / 255.0;
    let alpha = if floats == 4 { channel(24) } else { 1.0 };
    Some([channel(16), channel(8), channel(0), alpha])
}
fn tag_rgb(tag: Option<&Tag>) -> Option<[f32; 3]> {
    let [r, g, b, _] = tag_color(tag, 3)?;
    Some([r, g, b])
}
/// `BlockPos.CODEC` (`Codec.INT_STREAM`, three ints).
fn tag_block_pos(tag: Option<&Tag>) -> Option<[i32; 3]> {
    match tag? {
        Tag::IntArray(values) if values.len() == 3 => Some([values[0], values[1], values[2]]),
        Tag::List(l) if l.len() == 3 => {
            let mut pos = [0; 3];
            for (slot, value) in pos.iter_mut().zip(l) {
                *slot = tag_i32(value)?;
            }
            Some(pos)
        }
        _ => None,
    }
}
/// `ItemParticleOption`'s stack (`ItemStackTemplate.CODEC`): a bare item id,
/// or `{id, count, components}` as `ItemStack.CODEC` reads it. The count
/// converts as `Codec.INT` converts it (`Number.intValue`, truncating a
/// `Long`), as the command codec reads it; `from_nbt`'s saved-form range
/// check would instead default an out-of-i64-range count.
pub(in crate::game) fn item_particle_stack(tag: &Tag) -> Option<ItemStack> {
    match tag {
        Tag::String(_) => {
            let Tag::Compound(map) = Tag::compound([("id", tag.clone())]) else {
                return None;
            };
            ItemStack::from_nbt(&map)
        }
        Tag::Compound(map) => {
            let mut stack = ItemStack::from_nbt(map)?;
            if let Some(count) = map
                .get(&"count".into())
                .and_then(tag_i32)
                .filter(|count| (1..=99).contains(count))
            {
                stack.count = count as u32;
            }
            Some(stack)
        }
        _ => None,
    }
}
/// `BlockParticleOption`'s state (`BlockState.CODEC`): a block id, or
/// `{id, properties}`; the saved-chunk forms (`{Name, Properties}`, and an
/// `id[property=value]` string) read the same way. The id gains the
/// `minecraft:` namespace when it has none, as the registry key codec reads it.
pub(in crate::game) fn block_state_parts(tag: &Tag) -> Option<(String, Vec<(String, String)>)> {
    // The registry key codec's reading: `:stone` and `stone` both name
    // `minecraft:stone` (`Identifier.parse` fills an empty namespace).
    let normalize = |id: &str| {
        horizon_client_core::identifier::parse_identifier(id).unwrap_or_else(|| {
            if id.contains(':') {
                id.to_owned()
            } else {
                format!("minecraft:{id}")
            }
        })
    };
    let text = |t: &Tag| match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    };
    match tag {
        Tag::String(s) => {
            let s = s.to_string_lossy();
            let (id, props) = match s.split_once('[') {
                Some((id, rest)) => (id.trim(), rest.trim_end_matches(']')),
                None => (s.trim(), ""),
            };
            if id.is_empty() {
                return None;
            }
            let props = props
                .split(',')
                .filter_map(|pair| pair.split_once('='))
                .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
                .collect();
            Some((normalize(id), props))
        }
        Tag::Compound(map) => {
            let id = ["id", "Name"]
                .iter()
                .find_map(|key| map.get(&(*key).into()).and_then(text))?;
            // `FULL_CODEC` reads `properties` as a string map: a present
            // `properties` that is no such map (or carries a non-string
            // value) refuses the whole state, never a dropped property.
            let mut props = Vec::new();
            for key in ["properties", "Properties"] {
                if let Some(value) = map.get(&key.into()) {
                    let Tag::Compound(p) = value else {
                        return None;
                    };
                    for (k, v) in p {
                        props.push((k.to_string_lossy(), text(v)?));
                    }
                    break;
                }
            }
            Some((normalize(id.trim()), props))
        }
        _ => None,
    }
}
/// `block_state_parts` as the text `BlockStateArgument` reads (`id[k=v,...]`).
pub(in crate::game) fn block_state_text(tag: &Tag) -> Option<String> {
    let (id, props) = block_state_parts(tag)?;
    if props.is_empty() {
        Some(id)
    } else {
        let pairs: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
        Some(format!("{id}[{}]", pairs.join(",")))
    }
}
/// The particle a saved `custom_particle` names (`ParticleTypes.CODEC`).
pub(super) fn custom_particle_options(tag: &Tag) -> Option<ParticleOptions> {
    let Tag::Compound(map) = tag else {
        return None;
    };
    let Some(Tag::String(name)) = map.get(&"type".into()) else {
        return None;
    };
    particle_options(ParticleType::from_name(&name.to_string_lossy())?, map)
}
/// `ParticleTypes.CODEC`'s payload for `ty`: the type's own options codec.
/// The block types give `None` here: their sprite and tint (and the state a
/// LAN host sends) only the game resolves (`block_state_parts`, then
/// `Game::particle_sprite`), as `received_particle` does for the wire. An
/// item gives its unresolved `item_stack`; the game resolves its layers.
/// One that does not decode gives `None`.
pub(in crate::game) fn particle_options(
    ty: ParticleType,
    map: &Compound,
) -> Option<ParticleOptions> {
    let field = |key: &str| map.get(&key.into());
    // An optional float field (`power`): absent takes the default, present
    // must decode as a number or the whole options refuse.
    let optional_float = |key: &str, default: f32| match field(key) {
        Some(value) => tag_f32(value),
        None => Some(default),
    };
    // ScalableParticleOptionsBase.SCALE: required, within [0.01, 4].
    let scale = || {
        field("scale")
            .and_then(tag_f32)
            .filter(|s| (0.01..=4.0).contains(s))
    };
    Some(match ty {
        ParticleType::Block
        | ParticleType::BlockCrumble
        | ParticleType::BlockMarker
        | ParticleType::FallingDust
        | ParticleType::DustPillar => return None,
        // ItemParticleOption: the stack template, unresolved for the wire.
        ParticleType::Item => ParticleOptions {
            item_stack: Some(item_particle_stack(field("item")?)?),
            ..ParticleOptions::simple(ty)
        },
        // TrailParticleOption: `target` (Vec3), `color` (RGB) and `duration`
        // (positive int), all required.
        ParticleType::Trail => {
            let target = tag_vec3(field("target"))?;
            let [r, g, b] = tag_rgb(field("color"))?;
            let duration = tag_i32(field("duration")?).filter(|d| *d > 0)?;
            let byte = |c: f32| ((c * 255.0).round() as u32) & 255;
            ParticleOptions::trail(target, (byte(r) << 16) | (byte(g) << 8) | byte(b), duration)
        }
        // GeyserParticleOptions / GeyserBaseParticleOptions: `water_blocks` is
        // a positive int, `burst_impulse_base` a float.
        ParticleType::Geyser | ParticleType::GeyserPlume => {
            ParticleOptions::geyser(ty, tag_i32(field("water_blocks")?)?)
        }
        ParticleType::GeyserBase | ParticleType::GeyserPoof => ParticleOptions::geyser_base(
            ty,
            tag_i32(field("water_blocks")?)?,
            field("burst_impulse_base").and_then(tag_f32)?,
        ),
        // DustParticleOptions: color and scale, both required.
        ParticleType::Dust => ParticleOptions::dust(tag_rgb(field("color"))?, scale()?),
        ParticleType::DustColorTransition => ParticleOptions::dust_transition(
            tag_rgb(field("from_color"))?,
            tag_rgb(field("to_color"))?,
            scale()?,
        ),
        // ColorParticleOption: a required ARGB colour.
        ParticleType::EntityEffect | ParticleType::TintedLeaves | ParticleType::Flash => {
            ParticleOptions::colored(ty, tag_color(field("color"), 4)?)
        }
        // SpellParticleOption: color (default -1, white) and power.
        ParticleType::Effect | ParticleType::InstantEffect => {
            let [r, g, b] = match field("color") {
                Some(color) => tag_rgb(Some(color))?,
                None => [1.0; 3],
            };
            ParticleOptions {
                scale: optional_float("power", 1.0)?,
                ..ParticleOptions::colored(ty, [r, g, b, 1.0])
            }
        }
        // PowerParticleOption.
        ParticleType::DragonBreath => ParticleOptions {
            scale: optional_float("power", 1.0)?,
            ..ParticleOptions::simple(ty)
        },
        // SculkChargeParticleOptions.roll and ShriekParticleOption.delay are required.
        ParticleType::SculkCharge => {
            ParticleOptions::sculk_charge(field("roll").and_then(tag_f32)?)
        }
        ParticleType::Shriek => ParticleOptions::shriek(field("delay").and_then(tag_i32)?),
        // VibrationParticleOption: `destination` and `arrival_in_ticks`.
        // `SAFE_POSITION_SOURCE_CODEC` allows a block position source only,
        // whose centre is the point the signal flies to.
        ParticleType::Vibration => {
            let Tag::Compound(dest) = field("destination")? else {
                return None;
            };
            let Some(Tag::String(kind)) = dest.get(&"type".into()) else {
                return None;
            };
            if !matches!(kind.to_string_lossy().as_ref(), "block" | "minecraft:block") {
                return None;
            }
            let pos = tag_block_pos(dest.get(&"pos".into()))?;
            ParticleOptions::vibration(
                PositionSource::Block(pos),
                pos.map(|c| f64::from(c) + 0.5),
                tag_i32(field("arrival_in_ticks")?)?,
            )
        }
        _ => ParticleOptions::simple(ty),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flt(v: f32) -> Tag {
        Tag::Float(v.to_bits())
    }

    /// `AreaEffectCloud.updateParticle` with a `custom_particle`: the codec's
    /// type and payload win over the potion colour; none falls back to the
    /// entity effect in that colour.
    #[test]
    fn cloud_custom_particle_overrides_potion_colour() {
        let cloud = |custom: Option<Tag>| {
            let mut tag = Tag::compound([
                ("Pos", Tag::List(vec![Tag::Double(0f64.to_bits()); 3])),
                ("Radius", flt(3.0)),
                ("Duration", Tag::Int(200)),
            ]);
            if let (Tag::Compound(map), Some(custom)) = (&mut tag, custom) {
                map.insert("custom_particle".into(), custom);
            }
            crate::game::potions::potion_cloud_from_nbt(&tag)
                .unwrap()
                .1
                .potion
                .unwrap()
        };
        let none = cloud(None).particle();
        assert_eq!(none.ty, ParticleType::EntityEffect);
        let flame = cloud(Some(Tag::compound([("type", Tag::String("flame".into()))])));
        assert_eq!(flame.particle().ty, ParticleType::Flame);
        // `ParticleTypes.ELDER_GUARDIAN` is a plain type: the cloud draws the
        // apparition, not the potion-coloured entity effect.
        let guardian = cloud(Some(Tag::compound([(
            "type",
            Tag::String("minecraft:elder_guardian".into()),
        )])));
        assert_eq!(guardian.particle().ty, ParticleType::ElderGuardian);
        let dust = cloud(Some(Tag::compound([
            ("type", Tag::String("minecraft:dust".into())),
            ("color", Tag::List(vec![flt(1.0), flt(0.0), flt(0.0)])),
            ("scale", flt(2.0)),
        ])))
        .particle();
        assert_eq!(dust.ty, ParticleType::Dust);
        assert_eq!(dust.color[..3], [1.0, 0.0, 0.0]);
        assert_eq!(dust.scale, 2.0);
        let effect = cloud(Some(Tag::compound([
            ("type", Tag::String("entity_effect".into())),
            ("color", Tag::Int(0x00FF_8000u32 as i32)),
        ])))
        .particle();
        assert_eq!(effect.ty, ParticleType::EntityEffect);
        assert_eq!(effect.color[..3], [1.0, 128.0 / 255.0, 0.0]);
    }

    /// The options codecs' rules: `ColorParticleOption` keeps the colour's
    /// alpha (an int's top byte, the fourth float), float lists have a fixed
    /// length and are packed to 8-bit channels, dust needs a scale in
    /// [0.01, 4], and a spell's colour defaults to white. What fails to decode
    /// gives no custom particle.
    #[test]
    fn custom_particle_follows_the_option_codecs() {
        let decode = |fields: Vec<(&str, Tag)>| custom_particle_options(&Tag::compound(fields));
        let s = |v: &str| Tag::String(v.into());
        // 0x80FF0000: alpha 128, red.
        let tinted = decode(vec![
            ("type", s("entity_effect")),
            ("color", Tag::Int(0x80FF_0000u32 as i32)),
        ])
        .unwrap();
        assert_eq!(tinted.color, [1.0, 0.0, 0.0, 128.0 / 255.0]);
        // [r, g, b, a] = [0, 1, 0, 0.5]: floor(0.5 * 255) = 127.
        let listed = decode(vec![
            ("type", s("entity_effect")),
            (
                "color",
                Tag::List(vec![flt(0.0), flt(1.0), flt(0.0), flt(0.5)]),
            ),
        ])
        .unwrap();
        assert_eq!(listed.color, [0.0, 1.0, 0.0, 127.0 / 255.0]);
        let three = vec![flt(1.0), flt(0.0), flt(0.0)];
        assert!(
            decode(vec![
                ("type", s("entity_effect")),
                ("color", Tag::List(three.clone()))
            ])
            .is_none()
        );
        // RGB_COLOR_CODEC: 0.3 * 255 = 76.5, floored to 76.
        let dust = decode(vec![
            ("type", s("dust")),
            ("color", Tag::List(vec![flt(0.3), flt(0.0), flt(1.0)])),
            ("scale", flt(4.0)),
        ])
        .unwrap();
        assert_eq!(dust.color[..3], [76.0 / 255.0, 0.0, 1.0]);
        assert!(
            decode(vec![
                ("type", s("dust")),
                ("color", Tag::List(three.clone()))
            ])
            .is_none()
        );
        assert!(
            decode(vec![
                ("type", s("dust")),
                ("color", Tag::List(three.clone())),
                ("scale", flt(4.5))
            ])
            .is_none()
        );
        assert!(
            decode(vec![
                ("type", s("dust")),
                ("color", Tag::List(vec![flt(1.0); 4])),
                ("scale", flt(1.0))
            ])
            .is_none()
        );
        let spell = decode(vec![("type", s("effect"))]).unwrap();
        assert_eq!(spell.color[..3], [1.0, 1.0, 1.0]);
        // SpellParticleOption: a present `power` (or colour) that does not
        // decode as its codec reads it refuses the whole options.
        assert_eq!(
            decode(vec![("type", s("effect")), ("power", flt(2.0))])
                .unwrap()
                .scale,
            2.0
        );
        assert!(decode(vec![("type", s("effect")), ("power", s("fast"))]).is_none());
        assert!(
            decode(vec![
                ("type", s("effect")),
                ("color", s("red")),
                ("power", Tag::Int(1))
            ])
            .is_none()
        );
        assert!(decode(vec![("type", s("instant_effect")), ("power", s("fast"))]).is_none());
        assert!(decode(vec![("type", s("dragon_breath")), ("power", s("fast"))]).is_none());
        let vibration = decode(vec![
            ("type", s("vibration")),
            (
                "destination",
                Tag::compound([("type", s("block")), ("pos", Tag::IntArray(vec![0, 64, 0]))]),
            ),
            ("arrival_in_ticks", Tag::Int(20)),
        ])
        .unwrap();
        assert_eq!(
            vibration.vibration,
            Some((PositionSource::Block([0, 64, 0]), [0.5, 64.5, 0.5], 20))
        );
        // TrailParticleOption: target Vec3, RGB colour, positive duration.
        let trail = decode(vec![
            ("type", s("trail")),
            (
                "target",
                Tag::List(vec![Tag::Int(1), Tag::Int(2), Tag::Int(3)]),
            ),
            ("color", Tag::Int(0xFF8000)),
            ("duration", Tag::Int(20)),
        ])
        .unwrap();
        assert_eq!(trail.ty, ParticleType::Trail);
        assert_eq!(trail.trail, Some(([1.0, 2.0, 3.0], 20)));
        // A long-array target reads as its three numbers, as the NBT ops do.
        let array_trail = decode(vec![
            ("type", s("trail")),
            ("target", Tag::LongArray(vec![1, 2, 3])),
            ("color", Tag::Int(0)),
            ("duration", Tag::Int(5)),
        ])
        .unwrap();
        assert_eq!(array_trail.trail, Some(([1.0, 2.0, 3.0], 5)));
        assert_eq!(trail.color, [1.0, 128.0 / 255.0, 0.0, 1.0]);
        assert!(
            decode(vec![
                ("type", s("trail")),
                (
                    "target",
                    Tag::List(vec![Tag::Int(1), Tag::Int(2), Tag::Int(3)])
                ),
                ("color", Tag::Int(0)),
                ("duration", Tag::Int(0)),
            ])
            .is_none()
        );
        // ItemParticleOption: the stack template, count included.
        let item = decode(vec![
            ("type", s("item")),
            (
                "item",
                Tag::compound([("id", s("minecraft:apple")), ("count", Tag::Int(5))]),
            ),
        ])
        .unwrap();
        assert_eq!(item.ty, ParticleType::Item);
        assert_eq!(item.item_stack, Some(ItemStack::new("minecraft:apple", 5)));
        let bare = decode(vec![("type", s("item")), ("item", s("apple"))]).unwrap();
        assert_eq!(bare.item_stack, Some(ItemStack::new("minecraft:apple", 1)));
        // A Long count converts through `intValue`, as the command codec reads it.
        let long_count = decode(vec![
            ("type", s("item")),
            (
                "item",
                Tag::compound([
                    ("id", s("minecraft:apple")),
                    ("count", Tag::Long(4_294_967_301)),
                ]),
            ),
        ])
        .unwrap();
        assert_eq!(
            long_count.item_stack,
            Some(ItemStack::new("minecraft:apple", 5))
        );
        assert!(decode(vec![("type", s("sculk_charge"))]).is_none());
        assert!(decode(vec![("type", s("shriek"))]).is_none());
        assert_eq!(
            decode(vec![("type", s("shriek")), ("delay", Tag::Int(7))])
                .unwrap()
                .ty,
            ParticleType::Shriek
        );
    }

    /// `AreaEffectCloud.addAdditionalSaveData` writes `custom_particle` back.
    #[test]
    fn cloud_custom_particle_survives_a_save() {
        let particle = Tag::compound([("type", Tag::String("flame".into()))]);
        let tag = Tag::compound([
            ("Pos", Tag::List(vec![Tag::Double(0f64.to_bits()); 3])),
            ("Radius", flt(3.0)),
            ("Duration", Tag::Int(200)),
            ("custom_particle", particle.clone()),
        ]);
        let (at, cloud) = crate::game::potions::potion_cloud_from_nbt(&tag).unwrap();
        let _ = at;
        let saved = crate::game::potions::potion_cloud_to_nbt(&cloud, [1, 2, 3, 4], None);
        let Tag::Compound(map) = saved else {
            panic!("not a compound");
        };
        assert_eq!(map.get(&"custom_particle".into()), Some(&particle));
    }

    /// `BlockParticleOption`'s state as `block_state_parts` reads it: the
    /// codec's string and `{id, properties}` forms, and the saved-chunk
    /// `{Name, Properties}` form, all to (id, properties).
    #[test]
    fn block_state_parts_read_every_form() {
        let s = |v: &str| Tag::String(v.into());
        assert_eq!(
            block_state_parts(&s("minecraft:oak_log[axis=x]")),
            Some((
                "minecraft:oak_log".into(),
                vec![("axis".into(), "x".into())]
            ))
        );
        assert_eq!(
            block_state_parts(&Tag::compound([("id", s("minecraft:stone"))])),
            Some(("minecraft:stone".into(), vec![]))
        );
        assert_eq!(
            block_state_parts(&Tag::compound([
                ("Name", s("minecraft:oak_stairs")),
                ("Properties", Tag::compound([("facing", s("east"))])),
            ])),
            Some((
                "minecraft:oak_stairs".into(),
                vec![("facing".into(), "east".into())]
            ))
        );
        assert_eq!(
            block_state_text(&Tag::compound([
                ("id", s("minecraft:oak_log")),
                ("properties", Tag::compound([("axis", s("y"))])),
            ])),
            Some("minecraft:oak_log[axis=y]".into())
        );
        assert_eq!(block_state_parts(&Tag::Int(3)), None);
        // `FULL_CODEC`'s string map: a non-string property value (or a
        // `properties` that is no map) refuses the whole state.
        assert_eq!(
            block_state_parts(&Tag::compound([
                ("id", s("minecraft:oak_log")),
                ("properties", Tag::compound([("axis", Tag::Int(1))])),
            ])),
            None
        );
        assert_eq!(
            block_state_parts(&Tag::compound([
                ("id", s("minecraft:oak_log")),
                ("properties", Tag::Int(1)),
            ])),
            None
        );
        // An empty namespace reads as `minecraft:`, as `Identifier.parse` does.
        assert_eq!(
            block_state_parts(&s(":stone")),
            Some(("minecraft:stone".into(), vec![]))
        );
    }

    /// A cloud whose custom particle carries a block or an item draws that
    /// payload (resolved against the game), not the potion-coloured puff.
    #[test]
    #[ignore = "daily"]
    fn cloud_block_and_item_payloads_resolve_against_the_game() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let s = |v: &str| Tag::String(v.into());
            let cloud = |custom: Tag| {
                let tag = Tag::compound([
                    ("Pos", Tag::List(vec![Tag::Double(0f64.to_bits()); 3])),
                    ("Radius", flt(3.0)),
                    ("Duration", Tag::Int(200)),
                    ("custom_particle", custom),
                ]);
                crate::game::potions::potion_cloud_from_nbt(&tag)
                    .unwrap()
                    .1
                    .potion
                    .unwrap()
            };
            let block_cloud = cloud(Tag::compound([
                ("type", s("minecraft:block")),
                ("block_state", s("minecraft:stone")),
            ]));
            let (options, state) = game.resolved_cloud_particle(&block_cloud, [0.5, 64.5, 0.5]);
            assert_eq!(options.ty, ParticleType::Block);
            assert_eq!(
                options.block,
                Some(("block/stone".into(), 0xFFFFFF)),
                "the named block's crumbs"
            );
            assert!(state.is_some(), "the wire state rides along");
            let item_cloud = cloud(Tag::compound([
                ("type", s("item")),
                ("item", s("minecraft:apple")),
            ]));
            let (options, _) = game.resolved_cloud_particle(&item_cloud, [0.5, 64.5, 0.5]);
            assert_eq!(options.ty, ParticleType::Item);
            assert_eq!(options.item, Some(vec!["item/apple".into()]));
            assert_eq!(
                options.item_stack.as_ref().map(|stack| &*stack.item),
                Some("minecraft:apple")
            );
        });
    }
}
