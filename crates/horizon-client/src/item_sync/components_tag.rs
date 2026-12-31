use super::component_tags::{
    CAN_PLACE_ON, adventure_predicate_tag, attribute_modifiers_tag, bees_tag, block_state_tag,
    consumable_tag, death_protection_tag, equippable_tag, potion_effects_and_name, sign_text_tag,
    tool_tag,
};
use super::{Creative, attribute_modifiers, codec, dye_name, kinetic, resolve_item_name};
use horizon_core::nbt::Tag;
use horizon_protocol::buf::{Codec, Reader};
use horizon_protocol::item::{Component, Profile, Stack, Template, component};
use horizon_protocol::registry::{Builtin, Dynamic};

/// The item's patched components as vanilla's `components` compound.
pub(super) fn components_tag(
    s: &Stack,
    builtin: &Builtin,
    synced: &Dynamic,
    creative: Option<Creative<'_>>,
) -> Option<Tag> {
    let name = |id: i32| {
        builtin
            .get("minecraft:data_component_type")
            .and_then(|types| types.name(id))
            .or_else(|| {
                synced
                    .custom_components
                    .then(|| horizon_protocol::item::custom::name(id))
                    .flatten()
            })
    };
    let mut entries: Vec<(&str, Tag)> = Vec::new();
    for (kind, c) in &s.added {
        let Some(key) = name(*kind) else {
            continue;
        };
        let value = match c {
            // `ItemContainerContents`: a shulker box's items, for its tooltip.
            Component::Raw(bytes) if *kind == component::CONTAINER => {
                let Some(slots) = container_tag(bytes, builtin, synced, creative) else {
                    if creative.is_some() {
                        return None;
                    }
                    continue;
                };
                slots
            }
            // `SignText`: a copied sign's text, which this client's own placement
            // puts on the sign it predicts (#8102).
            Component::Raw(bytes)
                if matches!(
                    *kind,
                    component::SIGN_TEXT_FRONT | component::SIGN_TEXT_BACK
                ) =>
            {
                let Some(text) = sign_text_tag(bytes) else {
                    continue;
                };
                text
            }
            Component::Raw(bytes) if *kind == component::KINETIC_WEAPON => {
                let Some(kinetic) = kinetic::decode(bytes, builtin) else {
                    continue;
                };
                kinetic
            }
            // `ItemAttributeModifiers`: what the stack grants where it is worn or
            // held, which its tooltip and its wearer's attributes read in place
            // of its item type's (`item_attributes`).
            Component::Raw(bytes) if *kind == component::ATTRIBUTE_MODIFIERS => {
                let Some(modifiers) = attribute_modifiers::decode(bytes, builtin) else {
                    continue;
                };
                modifiers
            }
            // `DeathProtection`: the effects a stack runs when it saves its
            // holder. The activation animation's hand lookup reads them, and
            // an item like an apple with the component keeps its own look
            // instead of a plain totem's (#12632).
            Component::Raw(bytes) if *kind == component::DEATH_PROTECTION => {
                let Some(protection) = death_protection_tag(bytes, builtin) else {
                    continue;
                };
                protection
            }
            // AdventureModePredicate: the blocks an adventure player may break
            // or place on, which this client matches as the server does.
            Component::Raw(bytes) if matches!(*kind, component::CAN_BREAK | CAN_PLACE_ON) => {
                let Some(predicate) = adventure_predicate_tag(bytes, builtin) else {
                    continue;
                };
                predicate
            }
            // `Tool`: the stack's own mining rules, which this client's mining
            // prediction reads as the server does (#14641).
            Component::Raw(bytes) if *kind == component::TOOL => {
                let Some(tool) = tool_tag(bytes, builtin) else {
                    continue;
                };
                tool
            }
            // `ItemAttributeModifiers`: the stack's own modifiers, for its
            // tooltip (#14641).
            Component::Raw(bytes) if *kind == component::ATTRIBUTE_MODIFIERS => {
                let Some(modifiers) = attribute_modifiers_tag(bytes, builtin) else {
                    continue;
                };
                modifiers
            }
            Component::TrimDirect { material, pattern } => {
                use horizon_protocol::item::TrimHolder;
                let material = match material {
                    TrimHolder::Id(id) => {
                        let Some(name) = synced.name("minecraft:trim_material", *id) else {
                            continue;
                        };
                        Tag::String(name.into())
                    }
                    TrimHolder::Direct(value) => Tag::compound([
                        ("palette_id", Tag::String(value.palette_id.as_str().into())),
                        ("description", value.description.clone()),
                    ]),
                };
                let pattern = match pattern {
                    TrimHolder::Id(id) => {
                        let Some(name) = synced.name("minecraft:trim_pattern", *id) else {
                            continue;
                        };
                        Tag::String(name.into())
                    }
                    TrimHolder::Direct(value) => Tag::compound([
                        ("asset_id", Tag::String(value.asset_id.as_str().into())),
                        ("description", value.description.clone()),
                        ("decal", Tag::Byte(i8::from(value.decal))),
                    ]),
                };
                Tag::compound([("material", material), ("pattern", pattern)])
            }
            // `Bees`: a hive item's occupants, which its tooltip, its bundle
            // weight and whether it stacks read.
            Component::Raw(bytes) if *kind == component::BEES => {
                let Some(bees) = bees_tag(bytes, builtin) else {
                    continue;
                };
                bees
            }
            // `BlockItemStateProperties`: a hive's honey level, which its
            // tooltip and whether it stacks read, or a statue's pose.
            Component::Raw(bytes) if *kind == component::BLOCK_STATE => {
                let Some(state) = block_state_tag(bytes) else {
                    continue;
                };
                state
            }
            Component::Raw(bytes) if *kind == component::EQUIPPABLE => {
                let Some(tag) = equippable_tag(bytes, builtin) else {
                    continue;
                };
                tag
            }
            Component::Raw(bytes) if *kind == component::CONSUMABLE => {
                let Some(tag) = consumable_tag(bytes, builtin) else {
                    continue;
                };
                tag
            }
            Component::Raw(bytes) => {
                let Some(shape) = codec::shape(key) else {
                    continue;
                };
                let Some(value) = described_tag(shape, bytes, builtin, synced, creative) else {
                    if creative.is_some() {
                        return None;
                    }
                    // Read past, not decoded: the item keeps its prototype's value.
                    continue;
                };
                value
            }
            // Trim materials and patterns are synced registries, as enchantments are.
            Component::Trim { material, pattern } => {
                let (Some(material), Some(pattern)) = (
                    synced.name("minecraft:trim_material", *material),
                    synced.name("minecraft:trim_pattern", *pattern),
                ) else {
                    continue;
                };
                Tag::compound([
                    ("material", Tag::String(material.into())),
                    ("pattern", Tag::String(pattern.into())),
                ])
            }
            // Instruments are a synced registry: a goat horn names its own.
            Component::Instrument(id) => match synced.name("minecraft:instrument", *id) {
                Some(name) => Tag::String(name.into()),
                None => continue,
            },
            // BannerPatternLayers: each layer's pattern is a synced registry entry.
            Component::BannerPatterns(layers) => {
                let layers: Option<Vec<Tag>> = layers
                    .iter()
                    .map(|(pattern, color)| {
                        let pattern = synced.name("minecraft:banner_pattern", *pattern)?;
                        Some(Tag::compound([
                            ("pattern", Tag::String(pattern.into())),
                            ("color", Tag::String(dye_name(*color).into())),
                        ]))
                    })
                    .collect();
                let Some(layers) = layers else {
                    continue;
                };
                Tag::List(layers)
            }
            // `painting/variant`: a synced registry entry, as trims are.
            Component::PaintingVariant(id) => {
                let Some(name) = synced.name("minecraft:painting_variant", *id) else {
                    continue;
                };
                Tag::String(name.into())
            }
            // A shield's `base_color`: the dye's id.
            Component::Int(v) if *kind == component::BASE_COLOR => Tag::String(dye_name(*v).into()),
            Component::Int(v) if *kind == component::RARITY => {
                let rarity = ["common", "uncommon", "rare", "epic"];
                Tag::String(rarity.get(*v as usize).copied().unwrap_or("common").into())
            }
            Component::Int(v) => Tag::Int(*v),
            Component::Unit => Tag::Compound(Default::default()),
            Component::Bool(v) => Tag::Byte(i8::from(*v)),
            Component::Text(t) | Component::Nbt(t) => t.clone(),
            Component::Ident(v) => Tag::String(v.as_str().into()),
            Component::Lore(lines) => Tag::List(lines.clone()),
            // `Filterable.codec`'s record form, as `WritableBookContent`
            // saves: `{raw: ..}`, with `filtered` when the page has one.
            Component::WritableBook { pages, filtered } => Tag::compound([(
                "pages",
                Tag::List(
                    pages
                        .iter()
                        .enumerate()
                        .map(|(i, p)| match filtered.get(i).and_then(Option::as_ref) {
                            Some(f) => Tag::compound([
                                ("raw", Tag::String(p.as_str().into())),
                                ("filtered", Tag::String(f.as_str().into())),
                            ]),
                            None => Tag::compound([("raw", Tag::String(p.as_str().into()))]),
                        })
                        .collect(),
                ),
            )]),
            Component::WrittenBook(b)
                if creative.is_some()
                    && (!(0..=3).contains(&b.generation)
                        || b.title.encode_utf16().count() > 32
                        || b.title_filtered
                            .as_ref()
                            .is_some_and(|t| t.encode_utf16().count() > 32)) =>
            {
                return None;
            }
            Component::WrittenBook(b) => {
                let filterable = |raw: Tag, filtered: Option<Tag>| {
                    Tag::compound(
                        [("raw", raw)]
                            .into_iter()
                            .chain(filtered.map(|f| ("filtered", f))),
                    )
                };
                let title = filterable(
                    Tag::String(b.title.as_str().into()),
                    b.title_filtered.as_deref().map(|f| Tag::String(f.into())),
                );
                let pages = b
                    .pages
                    .iter()
                    .enumerate()
                    .map(|(i, page)| {
                        filterable(page.clone(), b.pages_filtered.get(i).cloned().flatten())
                    })
                    .collect();
                Tag::compound([
                    ("title", title),
                    ("author", Tag::String(b.author.as_str().into())),
                    ("generation", Tag::Int(b.generation)),
                    ("pages", Tag::List(pages)),
                    ("resolved", Tag::Byte(i8::from(b.resolved))),
                ])
            }
            Component::Fireworks { flight, explosions } => Tag::compound([
                ("flight_duration", Tag::Byte(*flight as i8)),
                (
                    "explosions",
                    Tag::List(explosions.iter().map(fireworks_tag).collect()),
                ),
            ]),
            Component::FireworkExplosion(e) => fireworks_tag(e),
            Component::LodestoneTracker { target, tracked } => {
                let mut entries = Vec::new();
                if let Some((dimension, pos)) = target {
                    entries.push((
                        "target",
                        Tag::compound([
                            ("dimension", Tag::String(dimension.as_str().into())),
                            ("pos", Tag::IntArray(pos.to_vec())),
                        ]),
                    ));
                }
                if !tracked {
                    entries.push(("tracked", Tag::Byte(0)));
                }
                Tag::compound(entries)
            }
            Component::Enchantments(list) => {
                // Enchantments are a synced (data-driven) registry: the
                // ids index the server's RegistryData, not the builtin
                // report, so a datapack enchantment names correctly.
                let levels = list.iter().filter_map(|(id, level)| {
                    let name = synced.name("minecraft:enchantment", *id)?;
                    Some((name, Tag::Int(*level)))
                });
                Tag::compound(levels)
            }
            // `AttackRange.CODEC`'s six names, in its order (vanilla 26.3):
            // the middle two are the creative reach, not a momentum.
            Component::AttackRange(v) => Tag::compound([
                ("min_reach", Tag::Float(v[0].to_bits())),
                ("max_reach", Tag::Float(v[1].to_bits())),
                ("min_creative_reach", Tag::Float(v[2].to_bits())),
                ("max_creative_reach", Tag::Float(v[3].to_bits())),
                ("hitbox_margin", Tag::Float(v[4].to_bits())),
                ("mob_factor", Tag::Float(v[5].to_bits())),
            ]),
            Component::Profile(p) if creative.is_some() && !valid_profile(p) => return None,
            Component::Profile(p) => profile_tag(p),
            // SuspiciousStewEffects' NBT: each effect by name and its duration.
            Component::StewEffects(list) => Tag::List(
                list.iter()
                    .filter_map(|(id, duration)| {
                        let name = builtin.get("minecraft:mob_effect")?.name(*id)?;
                        Some(Tag::compound([
                            ("id", Tag::String(name.into())),
                            ("duration", Tag::Int(*duration)),
                        ]))
                    })
                    .collect(),
            ),
            // PotionContents' NBT: the potion by name, the custom colour,
            // custom effects and custom name.
            Component::Potion {
                potion,
                color,
                rest,
            } => {
                let potion = potion.and_then(|id| builtin.get("minecraft:potion")?.name(id));
                let (effects, name) = potion_effects_and_name(rest, builtin);
                Tag::compound(
                    potion
                        .map(|name| ("potion", Tag::String(name.into())))
                        .into_iter()
                        .chain(color.map(|c| ("custom_color", Tag::Int(c))))
                        .chain(
                            (!effects.is_empty()).then_some(("custom_effects", Tag::List(effects))),
                        )
                        .chain(name.map(|n| ("custom_name", Tag::String(n.as_str().into())))),
                )
            }
            // ItemStackTemplate.CODEC: id, count and components.
            Component::Stacks(stacks) => {
                let mut items = Vec::new();
                for stack in stacks {
                    if let Some(item) = template_tag(stack, builtin, synced, creative) {
                        items.push(item);
                    } else if creative.is_some() {
                        return None;
                    }
                }
                Tag::List(items)
            }
            Component::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => Tag::compound([
                (
                    "floats",
                    Tag::List(floats.iter().map(|f| Tag::Float(f.to_bits())).collect()),
                ),
                (
                    "flags",
                    Tag::List(flags.iter().map(|b| Tag::Byte(i8::from(*b))).collect()),
                ),
                (
                    "strings",
                    Tag::List(
                        strings
                            .iter()
                            .map(|s| Tag::String(s.as_str().into()))
                            .collect(),
                    ),
                ),
                (
                    "colors",
                    Tag::List(colors.iter().map(|c| Tag::Int(*c)).collect()),
                ),
            ]),
            Component::TooltipDisplay {
                split,
                hide,
                hidden,
            } => {
                let hidden = hidden
                    .iter()
                    .filter_map(|id| Some(Tag::String(name(*id)?.into())));
                // As `OptionalFieldCodec`, the saved form leaves default-valued
                // `split_lines` and `hide_tooltip` out.
                let mut entries = vec![("hidden_components", Tag::List(hidden.collect()))];
                if !*split {
                    entries.push(("split_lines", Tag::Byte(0)));
                }
                if *hide {
                    entries.push(("hide_tooltip", Tag::Byte(1)));
                }
                Tag::compound(entries)
            }
        };
        entries.push((key, value));
    }
    let mut out = Tag::compound(entries);
    if let Tag::Compound(map) = &mut out {
        for id in &s.removed {
            // `DataComponentPatch` keeps every removal: without its `item_model` a stack draws
            // nothing, and prototype overrides such as !brewing_fuel stay on creative return.
            if let Some(key) = name(*id) {
                map.insert(
                    format!("!{key}").as_str().into(),
                    Tag::Compound(Default::default()),
                );
            }
            if synced.custom_components
                && let Some(name) = horizon_protocol::item::custom::name(*id)
            {
                map.insert(
                    format!("!{name}").as_str().into(),
                    Tag::Compound(Default::default()),
                );
            }
        }
    }
    Some(out)
}

/// A component `codec` describes, from its wire bytes.
fn described_tag(
    shape: codec::Shape,
    bytes: &[u8],
    builtin: &Builtin,
    synced: &Dynamic,
    creative: Option<Creative<'_>>,
) -> Option<Tag> {
    let name = |registry: &str, id: i32| {
        builtin
            .get(registry)
            .and_then(|r| r.name(id))
            .or_else(|| synced.name(registry, id))
            .map(str::to_owned)
    };
    // As `ItemStackTemplate.CODEC` saves it: a count of one and no components are left out.
    let template = |r: &mut Reader| {
        let mut saved = template_tag(&Template::read(r).ok()?, builtin, synced, creative)?;
        if let Tag::Compound(map) = &mut saved {
            if saved_count_is_one(map) {
                map.remove(&"count".into());
            }
            if matches!(map.get(&"components".into()), Some(Tag::Compound(c)) if c.is_empty()) {
                map.remove(&"components".into());
            }
        }
        Some(saved)
    };
    shape.decode(
        bytes,
        &codec::Decode {
            name: &name,
            template: &template,
            creative,
            id: &|registry, key| {
                builtin
                    .get(registry)
                    .and_then(|r| r.id(key))
                    .or_else(|| synced.id(registry, key))
            },
        },
    )
}

fn saved_count_is_one(template: &horizon_core::nbt::Compound) -> bool {
    matches!(template.get(&"count".into()), Some(Tag::Int(1)))
}

/// An `ItemStackTemplate` as its NBT codec writes it: id, count and components.
fn template_tag(
    t: &Stack,
    builtin: &Builtin,
    synced: &Dynamic,
    creative: Option<Creative<'_>>,
) -> Option<Tag> {
    let name = resolve_item_name(builtin, t.item).filter(|&name| name != "minecraft:air")?;
    if !horizon_items::item_data::TEMPLATE_COUNTS.contains(&i64::from(t.count)) {
        return None;
    }
    Some(Tag::compound([
        ("id", Tag::String(name.into())),
        ("count", Tag::Int(t.count)),
        ("components", components_tag(t, builtin, synced, creative)?),
    ]))
}

/// `ItemContainerContents.STREAM_CODEC`, one optional template per slot, as
/// the saved `container` lists the slots that hold one.
fn container_tag(
    bytes: &[u8],
    builtin: &Builtin,
    synced: &Dynamic,
    creative: Option<Creative<'_>>,
) -> Option<Tag> {
    let mut r = Reader::new(bytes);
    let mut slots = Vec::new();
    for slot in 0..r.count(256).ok()? {
        if r.bool().ok()? {
            let stack = Template::read(&mut r).ok()?;
            if let Some(item) = template_tag(&stack, builtin, synced, creative) {
                slots.push(Tag::compound([
                    ("slot", Tag::Int(slot as i32)),
                    ("item", item),
                ]));
            } else if creative.is_some() {
                return None;
            }
        }
    }
    Some(Tag::List(slots))
}

/// A wire `FireworkExplosion` as vanilla's NBT codec writes it
/// (`FireworkExplosion.Shape`'s BY_ID order).
fn fireworks_tag(e: &horizon_protocol::item::FireworkExplosion) -> Tag {
    const SHAPES: [&str; 5] = ["small_ball", "large_ball", "star", "creeper", "burst"];
    let ints = |c: &[i32]| Tag::List(c.iter().map(|c| Tag::Int(*c)).collect());
    Tag::compound([
        (
            "shape",
            Tag::String(
                SHAPES
                    .get(e.shape.max(0) as usize)
                    .copied()
                    .unwrap_or("small_ball")
                    .into(),
            ),
        ),
        ("colors", ints(&e.colors)),
        ("fade_colors", ints(&e.fade)),
        ("has_trail", Tag::Byte(i8::from(e.trail))),
        ("has_twinkle", Tag::Byte(i8::from(e.twinkle))),
    ])
}

/// `ExtraCodecs.PLAYER_NAME` and `PlayerSkin.Patch` on a partial or full profile.
pub(crate) fn valid_profile(p: &Profile) -> bool {
    p.name
        .as_deref()
        .is_none_or(|name| name.len() <= 16 && name.bytes().all(|b| b.is_ascii_graphic()))
        && [&p.skin.body, &p.skin.cape, &p.skin.elytra]
            .into_iter()
            .flatten()
            .all(|texture| {
                horizon_client_core::identifier::parse_identifier(texture)
                    .is_some_and(|id| id.len() <= 32767)
            })
}

/// A `minecraft:profile` component as the item data JSON the model reads.
fn profile_tag(p: &Profile) -> Tag {
    crate::entity_nbt::profile_nbt(&horizon_protocol::entity_data::Profile {
        name: p.name.clone(),
        uuid: p.id,
        properties: p
            .properties
            .iter()
            .map(
                |(name, value, signature)| horizon_protocol::packets::login::Property {
                    name: name.clone(),
                    value: value.clone(),
                    signature: signature.clone(),
                },
            )
            .collect(),
        body: p.skin.body.clone(),
        cape: p.skin.cape.clone(),
        elytra: p.skin.elytra.clone(),
        slim: p.skin.slim,
    })
}
