//! Encoding `ItemStack` values and data components into protocol `Stack`s.
use super::stack_writers::{
    builtin_component, dye_id, firework_components, potion_contents, sign_text_bytes, tag_text,
    trim_component, write_holder_set, write_sound,
};
use crate::items::ItemStack;
use horizon_protocol::item::Stack;

/// The off hand slot is conventionally 40 in saves and 45 in the menu.
/// `synced_id` names an entry of a synced registry (enchantments, trim
/// materials and patterns) by its id on this connection.
pub fn stack_to_network(
    item_id: impl Fn(&str) -> i32,
    synced_id: impl Fn(&str, &str) -> Option<i32>,
    s: &Option<ItemStack>,
) -> Option<Stack> {
    Some(network_stack(&item_id, &synced_id, s.as_ref()?))
}

/// Encode with the sending world's block definitions, including nested stacks.
pub fn stack_with_blocks(
    item_id: impl Fn(&str) -> i32,
    synced_id: impl Fn(&str, &str) -> Option<i32>,
    s: &Option<ItemStack>,
    blocks: Option<&horizon_world::registry::BlockRegistry>,
) -> Option<Stack> {
    Some(encode_stack(&item_id, &synced_id, s.as_ref()?, blocks))
}

/// The components `network_stack` writes through `builtin_component`.
const BUILTIN_COMPONENTS: [(&str, i32); 10] = {
    use horizon_protocol::item::component::*;
    [
        ("minecraft:can_place_on", CAN_PLACE_ON),
        ("minecraft:can_break", CAN_BREAK),
        // The client predicts mining with the stack's own tool and shows
        // the stack's own attribute modifiers (#14641).
        ("minecraft:tool", TOOL),
        ("minecraft:consumable", CONSUMABLE),
        ("minecraft:attribute_modifiers", ATTRIBUTE_MODIFIERS),
        // A hive item's bees: its tooltip, its bundle weight and whether
        // it stacks all read them.
        ("minecraft:bees", BEES),
        // A block item's state: a hive's honey level, a statue's pose.
        ("minecraft:block_state", BLOCK_STATE),
        // Equipment and combat: where the stack is worn and what it looks like
        // there, and how it hits, blocks and saves its holder (#27689).
        ("minecraft:equippable", EQUIPPABLE),
        ("minecraft:attack_range", ATTACK_RANGE),
        ("minecraft:death_protection", DEATH_PROTECTION),
    ]
};

/// The components `network_stack` writes one by one.
const WRITTEN_COMPONENTS: [&str; 41] = [
    "minecraft:custom_data",
    "minecraft:max_stack_size",
    "minecraft:max_damage",
    "minecraft:damage",
    "minecraft:unbreakable",
    "minecraft:custom_name",
    "minecraft:item_name",
    "minecraft:item_model",
    "minecraft:lore",
    "minecraft:rarity",
    "minecraft:enchantments",
    "minecraft:custom_model_data",
    "minecraft:tooltip_display",
    "minecraft:repair_cost",
    "minecraft:enchantment_glint_override",
    "minecraft:glider",
    "minecraft:tooltip_style",
    "minecraft:kinetic_weapon",
    "minecraft:stored_enchantments",
    "minecraft:dyed_color",
    "minecraft:map_id",
    "minecraft:map_post_processing",
    "minecraft:charged_projectiles",
    "minecraft:bundle_contents",
    "minecraft:potion_contents",
    "minecraft:suspicious_stew_effects",
    "minecraft:writable_book_content",
    "minecraft:written_book_content",
    "minecraft:trim",
    "minecraft:instrument",
    "minecraft:ominous_bottle_amplifier",
    "minecraft:lodestone_tracker",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:profile",
    "minecraft:banner_patterns",
    "minecraft:base_color",
    "minecraft:container",
    "minecraft:painting/variant",
    "minecraft:sign_text_front",
    "minecraft:sign_text_back",
];

/// Whether `network_stack` can send a stack's own value of a built-in component.
pub(super) fn has_encoder(name: &str) -> bool {
    has_hand_encoder(name) || crate::item_sync::codec::shape(name).is_some()
}

/// Whether `network_stack` writes `name` itself rather than by its description.
fn has_hand_encoder(name: &str) -> bool {
    BUILTIN_COMPONENTS.iter().any(|(known, _)| *known == name) || WRITTEN_COMPONENTS.contains(&name)
}

/// The components `network_stack` has already said it cannot send.
static UNSENT_COMPONENTS: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Whether `name` is new to `reported`, which keeps it from then on.
pub(super) fn first_report(
    reported: &std::sync::Mutex<std::collections::BTreeSet<String>>,
    name: &str,
) -> bool {
    let mut reported = reported.lock().unwrap_or_else(|e| e.into_inner());
    !reported.contains(name) && reported.insert(name.to_owned())
}

/// A built-in component's id.
fn component_kind(name: &str) -> Option<i32> {
    let at = horizon_protocol::item::component::NAMES
        .iter()
        .position(|known| *known == name)?;
    Some(at as i32)
}

/// Convert a borrowed item template with the same component codecs as inventory slots.
pub(in super::super) fn network_stack(
    item_id: &dyn Fn(&str) -> i32,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
    s: &ItemStack,
) -> Stack {
    encode_stack(item_id, synced_id, s, None)
}

fn encode_stack(
    item_id: &dyn Fn(&str) -> i32,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
    s: &ItemStack,
    blocks: Option<&horizon_world::registry::BlockRegistry>,
) -> Stack {
    let enchantment_id = |name: &str| synced_id("minecraft:enchantment", name);
    let mut stack = Stack::new(item_id(&s.item), s.count as i32);
    if s.damage > 0 {
        stack.added.push((
            horizon_protocol::item::component::DAMAGE,
            horizon_protocol::item::Component::Int(s.damage as i32),
        ));
    }
    let enchantments: Vec<(i32, i32)> = s
        .enchantments()
        .iter()
        .filter_map(|(e, level)| Some((enchantment_id(e)?, *level as i32)))
        .collect();
    if !enchantments.is_empty() {
        stack.added.push((
            horizon_protocol::item::component::ENCHANTMENTS,
            horizon_protocol::item::Component::Enchantments(enchantments),
        ));
    }
    let stored: Vec<(i32, i32)> = s
        .stored_enchantments()
        .iter()
        .filter_map(|(e, level)| Some((enchantment_id(e)?, *level as i32)))
        .collect();
    if !stored.is_empty() {
        stack.added.push((
            horizon_protocol::item::component::STORED_ENCHANTMENTS,
            horizon_protocol::item::Component::Enchantments(stored),
        ));
    }
    if let Some(d) = s.data() {
        let glint = "minecraft:enchantment_glint_override";
        if d.other("!minecraft:enchantment_glint_override").is_some() {
            stack
                .removed
                .push(horizon_protocol::item::component::ENCHANTMENT_GLINT_OVERRIDE);
        } else if let Some(value) = d.other(glint).and_then(crate::item_data::component_bool) {
            stack.added.push((
                horizon_protocol::item::component::ENCHANTMENT_GLINT_OVERRIDE,
                horizon_protocol::item::Component::Bool(value),
            ));
        }
        // TridentItem.use runs on both peers: each must see the stack's own durability limit.
        if let Some(horizon_core::nbt::Tag::Int(max)) = d.other("minecraft:max_damage") {
            stack.added.push((
                horizon_protocol::item::component::MAX_DAMAGE,
                horizon_protocol::item::Component::Int(*max),
            ));
        }
        // Unbreakable is a unit component; clients need its presence for the
        // durability bar, tooltip and item model, including in single player.
        if d.other("minecraft:unbreakable").is_some() {
            stack.added.push((
                horizon_protocol::item::component::UNBREAKABLE,
                horizon_protocol::item::Component::Unit,
            ));
        }
        // Glider too: the client starts a glide on its own (`LocalPlayer.aiStep`:
        // `tryToStartFallFlying` reads `canGlideUsing`), so a chestplate given
        // `glider` by a command or a mod glides only if its client sees it.
        if matches!(
            d.other("minecraft:glider"),
            Some(horizon_core::nbt::Tag::Compound(_))
        ) {
            stack.added.push((
                horizon_protocol::item::component::GLIDER,
                horizon_protocol::item::Component::Unit,
            ));
        }
        if let Some(component) = d
            .other("minecraft:kinetic_weapon")
            .and_then(|value| crate::item_sync::kinetic::encode(value, synced_id))
        {
            stack
                .added
                .push((horizon_protocol::item::component::KINETIC_WEAPON, component));
        }
        // These built-ins use their own stream codecs, not the custom NBT route.
        for (name, kind) in BUILTIN_COMPONENTS {
            // `StackData::other` answers "!name" from the list alone (it is none of the fields it answers by
            // name): read it there, without building the key text for each built-in and stack.
            if d.other
                .iter()
                .any(|(key, _)| key.strip_prefix('!') == Some(name))
            {
                stack.removed.push(kind);
            } else if let Some(value) = d.other(name)
                && let Some(component) = builtin_component(name, value, synced_id)
            {
                stack.added.push((kind, component));
            }
        }
        let template = |tag: &horizon_core::nbt::Tag| {
            let inner = horizon_items::item_data::template_from(tag)?;
            if &*inner.item == "minecraft:air" || item_id(&inner.item) <= 0 {
                return None;
            }
            let mut w = horizon_protocol::buf::Writer::new();
            <horizon_protocol::item::Template as horizon_protocol::buf::Codec<_>>::write(
                &encode_stack(item_id, synced_id, &inner, blocks),
                &mut w,
            );
            Some(w.data)
        };
        let codec = crate::item_sync::codec::Encode {
            blocks,
            id: synced_id,
            template: &template,
            sound: &|value, w| write_sound(value, synced_id, w),
            holder_set: &|registry, value, w| write_holder_set(registry, value, synced_id, w),
        };
        let described = |name: &str, value: &horizon_core::nbt::Tag| {
            let bytes = crate::item_sync::codec::shape(name)?.encode(value, &codec)?;
            Some((
                component_kind(name)?,
                horizon_protocol::item::Component::Raw(bytes),
            ))
        };
        // Kept in its own field rather than among `other`.
        if d.pot_decorations.is_some()
            && let Some(value) = horizon_items::item_data::components_tag(0, Some(d))
                .as_ref()
                .and_then(|c| c.get("minecraft:pot_decorations"))
            && let Some(added) = described("minecraft:pot_decorations", value)
        {
            stack.added.push(added);
        }
        for (name, value) in &d.other {
            let (removed, kind) = match name.strip_prefix('!') {
                Some(kind) => (true, kind),
                None => (false, name.as_str()),
            };
            if removed {
                // Resolve every removal through the peer's canonical registry, including
                // built-ins without a modelled value. Earlier codec branches may have
                // already recorded this removal.
                if let Some(id) = crate::item_sync::codec::shape(kind)
                    .and_then(|_| component_kind(kind))
                    .or_else(|| synced_id("minecraft:data_component_type", kind))
                    && !stack.removed.contains(&id)
                {
                    stack.removed.push(id);
                }
            } else if horizon_protocol::item::custom::id(kind).is_some() {
                if let Some(id) = synced_id("minecraft:data_component_type", kind) {
                    stack
                        .added
                        .push((id, horizon_protocol::item::Component::Nbt(value.clone())));
                } else {
                    log::warn!("Cannot send custom component {kind} to this peer");
                }
            } else if !has_hand_encoder(kind)
                && let Some(added) = described(kind, value)
            {
                stack.added.push(added);
            } else if !has_encoder(kind) && first_report(&UNSENT_COMPONENTS, kind) {
                log::warn!(
                    "Item component {kind} has no network encoder: clients see the item's default"
                );
            }
        }
        if let Some(rgb) = d.dyed_color {
            stack.added.push((
                horizon_protocol::item::component::DYED_COLOR,
                horizon_protocol::item::Component::Int(rgb),
            ));
        }
        if let Some(trim) = &d.trim
            && let Some(component) = trim_component(trim, synced_id)
        {
            stack
                .added
                .push((horizon_protocol::item::component::TRIM, component));
        }
        // BannerPatternLayers: each pattern a reference into the synced registry;
        // a layer that has none leaves the stack without the component. An
        // ominous banner made by the raid keeps only its flag, so its layers
        // are the ones the NBT encoder synthesises from it.
        let patterns: Option<Vec<(&str, &str)>> =
            if d.ominous_banner && d.banner_patterns.is_empty() {
                Some(crate::item_data::OMINOUS_LAYERS.to_vec())
            } else {
                // A direct holder is not in the synced registry: one in the list
                // leaves the stack without the component, as an unknown id does.
                d.banner_patterns
                    .iter()
                    .map(|layer| Some((layer.pattern.id()?, &*layer.color)))
                    .collect()
            };
        let layers: Option<Vec<(i32, i32)>> = patterns
            .unwrap_or_default()
            .iter()
            .map(|(pattern, color)| {
                let name = if pattern.contains(':') {
                    pattern.to_string()
                } else {
                    format!("minecraft:{pattern}")
                };
                Some((
                    synced_id("minecraft:banner_pattern", &name)?,
                    dye_id(color)?,
                ))
            })
            .collect();
        if let Some(layers) = layers.filter(|layers| !layers.is_empty()) {
            stack.added.push((
                horizon_protocol::item::component::BANNER_PATTERNS,
                horizon_protocol::item::Component::BannerPatterns(layers),
            ));
        }
        // The raid captain's banner: `Raid.getBannerComponentPatch` gives it
        // the ominous name, rarity and hidden layers, which `StackData` keeps
        // as `ominous_banner` rather than in `other` (#12530).
        if d.ominous_banner {
            stack.added.push((
                horizon_protocol::item::component::ITEM_NAME,
                horizon_protocol::item::Component::Text(horizon_core::nbt::Tag::compound([(
                    "translate",
                    horizon_core::nbt::Tag::String("block.minecraft.ominous_banner".into()),
                )])),
            ));
            stack.added.push((
                horizon_protocol::item::component::RARITY,
                horizon_protocol::item::Component::Int(1),
            ));
        }
        // `tooltip_display`: `hide_tooltip` and the hidden components, which
        // the client's tooltip reads. The raid banner hides its layers too.
        let display = d.other("minecraft:tooltip_display");
        if display.is_some() || d.ominous_banner {
            let hide = display
                .and_then(|t| crate::save::number(t.get("hide_tooltip")))
                .is_some_and(|v| v != 0);
            let split = display
                .and_then(|t| t.get("split_lines"))
                .and_then(crate::item_data::component_bool)
                .unwrap_or(true);
            let mut hidden: Vec<i32> = match display.and_then(|t| t.get("hidden_components")) {
                Some(horizon_core::nbt::Tag::List(names)) => names
                    .iter()
                    .filter_map(|name| {
                        synced_id(
                            "minecraft:data_component_type",
                            &crate::save::text(Some(name))?,
                        )
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let layers = horizon_protocol::item::component::BANNER_PATTERNS;
            if d.ominous_banner && !hidden.contains(&layers) {
                hidden.push(layers);
            }
            stack.added.push((
                horizon_protocol::item::component::TOOLTIP_DISPLAY,
                horizon_protocol::item::Component::TooltipDisplay {
                    split,
                    hide,
                    hidden,
                },
            ));
        }
        // `painting/variant`: a reference into the synced registry.
        if let Some(id) = crate::save::text(d.other("minecraft:painting/variant")).and_then(|v| {
            synced_id(
                "minecraft:painting_variant",
                &horizon_world::datafix::dynamic::namespaced(&v),
            )
        }) {
            stack.added.push((
                horizon_protocol::item::component::PAINTING_VARIANT,
                horizon_protocol::item::Component::PaintingVariant(id),
            ));
        }
        // `sign_text_front` and `sign_text_back`: a copied sign's text, which the
        // client's own placement puts on the sign it predicts (#8102).
        for (name, kind) in [
            (
                "minecraft:sign_text_front",
                horizon_protocol::item::component::SIGN_TEXT_FRONT,
            ),
            (
                "minecraft:sign_text_back",
                horizon_protocol::item::component::SIGN_TEXT_BACK,
            ),
        ] {
            if let Some(bytes) = d.other(name).and_then(sign_text_bytes) {
                stack
                    .added
                    .push((kind, horizon_protocol::item::Component::Raw(bytes)));
            }
        }
        // A shield's `base_color`.
        if let Some(id) = d.base_color.as_deref().and_then(dye_id) {
            stack.added.push((
                horizon_protocol::item::component::BASE_COLOR,
                horizon_protocol::item::Component::Int(id),
            ));
        }
        if let Some(id) = d.map_id {
            stack.added.push((
                horizon_protocol::item::component::MAP_ID,
                horizon_protocol::item::Component::Int(id),
            ));
        }
        if d.repair_cost > 0 {
            stack.added.push((
                horizon_protocol::item::component::REPAIR_COST,
                horizon_protocol::item::Component::Int(d.repair_cost as i32),
            ));
        }
        if let Some(mode) = d.map_post_processing {
            stack.added.push((
                horizon_protocol::item::component::MAP_POST_PROCESSING,
                horizon_protocol::item::Component::Int(i32::from(mode)),
            ));
        }
        if let Some(amplifier) = d.ominous_amplifier {
            stack.added.push((
                horizon_protocol::item::component::OMINOUS_BOTTLE_AMPLIFIER,
                horizon_protocol::item::Component::Int(i32::from(amplifier)),
            ));
        }
        stack.added.extend(firework_components(d));
        // A direct instrument uses the shared holder codec. Keep references
        // typed so the protocol can remap their registry id for this peer.
        let instrument = "minecraft:instrument";
        if let Some(value) = d.other(instrument) {
            if matches!(value, horizon_core::nbt::Tag::Compound(_)) {
                stack.added.extend(described(instrument, value));
            } else if let Some(id) = tag_text(value).and_then(|name| {
                synced_id(
                    instrument,
                    &horizon_world::datafix::dynamic::namespaced(&name),
                )
            }) {
                stack.added.push((
                    horizon_protocol::item::component::INSTRUMENT,
                    horizon_protocol::item::Component::Instrument(id),
                ));
            }
        }
        // The compass's lodestone target.
        if let Some(t) = d.other("minecraft:lodestone_tracker") {
            let target = t.get("target").and_then(|g| {
                let Some(horizon_core::nbt::Tag::IntArray(pos)) = g.get("pos") else {
                    return None;
                };
                let dimension = crate::save::text(g.get("dimension"))?;
                Some((dimension, [*pos.first()?, *pos.get(1)?, *pos.get(2)?]))
            });
            let tracked = crate::save::number(t.get("tracked")).is_none_or(|v| v != 0);
            stack.added.push((
                horizon_protocol::item::component::LODESTONE_TRACKER,
                horizon_protocol::item::Component::LodestoneTracker { target, tracked },
            ));
        }
        // PotionContents: the potion by its `minecraft:potion` id, the custom
        // colour, custom effects and custom name.
        if let Some(contents) = potion_contents(d, synced_id) {
            stack
                .added
                .push((horizon_protocol::item::component::POTION_CONTENTS, contents));
        }
        // SuspiciousStewEffects: each effect by its `minecraft:mob_effect` id.
        if !d.stew_effects.is_empty() {
            let effects = d
                .stew_effects
                .iter()
                .filter_map(|(effect, duration)| {
                    let name = horizon_world::datafix::dynamic::namespaced(effect);
                    Some((synced_id("minecraft:mob_effect", &name)?, *duration))
                })
                .collect();
            stack.added.push((
                horizon_protocol::item::component::SUSPICIOUS_STEW_EFFECTS,
                horizon_protocol::item::Component::StewEffects(effects),
            ));
        }
        // A loaded crossbow's ammunition.
        if !d.charged.is_empty() {
            let charged = d
                .charged
                .iter()
                .map(|c| encode_stack(item_id, synced_id, c, blocks))
                .collect();
            stack.added.push((
                horizon_protocol::item::component::CHARGED_PROJECTILES,
                horizon_protocol::item::Component::Stacks(charged),
            ));
        }
        // `ItemContainerContents`: a shulker box's items, for its tooltip
        // (ClientContainerTooltip). The wire form is the slot count, then one
        // optional template per slot, so the guest's stack lists the same items
        // the host's holds.
        if !d.container.is_empty() {
            let slots: Vec<(i32, Stack)> = d
                .container
                .iter()
                .map(|(slot, s)| {
                    (
                        i32::from(*slot),
                        encode_stack(item_id, synced_id, s, blocks),
                    )
                })
                .collect();
            // The saved list names only the filled slots; the codec counts them
            // all, from the first to the last that holds one.
            let size = slots.iter().map(|(slot, _)| slot + 1).max().unwrap_or(0);
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(size);
            for slot in 0..size {
                let stack = slots.iter().find(|(at, _)| *at == slot).map(|(_, s)| s);
                w.bool(stack.is_some());
                if let Some(stack) = stack {
                    <horizon_protocol::item::Template as horizon_protocol::buf::Codec<Stack>>::write(
                        stack,
                        &mut w,
                    );
                }
            }
            stack.added.push((
                horizon_protocol::item::component::CONTAINER,
                horizon_protocol::item::Component::Raw(w.data),
            ));
        }
        // What a bundle holds, for its tooltip (ClientBundleTooltip); a
        // bundle's removed contents stay removed (`bundle[!bundle_contents]`).
        if d.other("!minecraft:bundle_contents").is_some() {
            stack
                .removed
                .push(horizon_protocol::item::component::BUNDLE_CONTENTS);
        } else if !d.bundle_contents.is_empty() {
            let contents = d
                .bundle_contents
                .iter()
                .map(|c| encode_stack(item_id, synced_id, c, blocks))
                .collect();
            stack.added.push((
                horizon_protocol::item::component::BUNDLE_CONTENTS,
                horizon_protocol::item::Component::Stacks(contents),
            ));
        }
        // The books a lectern shows and a guest reads.
        if !d.writable_pages.is_empty() {
            stack.added.push((
                horizon_protocol::item::component::WRITABLE_BOOK_CONTENT,
                horizon_protocol::item::Component::WritableBook {
                    pages: d.writable_pages.clone(),
                    filtered: d.writable_filtered().to_vec(),
                },
            ));
        }
        if let Some(w) = &d.written
            && w.generation <= 3
            && w.title.encode_utf16().count() <= 32
        {
            stack.added.push((
                horizon_protocol::item::component::WRITTEN_BOOK_CONTENT,
                horizon_protocol::item::Component::WrittenBook(
                    horizon_protocol::item::WrittenBook {
                        title: w.title.clone(),
                        author: w.author.clone(),
                        generation: i32::from(w.generation),
                        pages: if w.page_tags.len() == w.pages.len() {
                            w.page_tags.clone()
                        } else {
                            w.pages
                                .iter()
                                .map(|p| horizon_protocol::text::literal(p))
                                .collect()
                        },
                        resolved: w.resolved,
                        title_filtered: w.title_filtered.clone(),
                        pages_filtered: w.pages_filtered.clone(),
                    },
                ),
            ));
        }
    }
    // Keep the component's styles across integrated-server and LAN inventory sync.
    if let Some(name) = s.data().and_then(|d| d.other("minecraft:custom_name")) {
        stack.added.push((
            horizon_protocol::item::component::CUSTOM_NAME,
            horizon_protocol::item::Component::Text(name.clone()),
        ));
    }
    // Lore lines as loaded or as a server mod wrote them (a list of text
    // components), so a server menu's items can say more than their name.
    if let Some(lore_tag) = s.data().and_then(|d| d.other("minecraft:lore")) {
        let lines = match lore_tag {
            horizon_core::nbt::Tag::List(lines) => Some(lines.clone()),
            // A string is one literal line, as ComponentSerialization decodes a string tag.
            horizon_core::nbt::Tag::Compound(_) | horizon_core::nbt::Tag::String(_) => {
                Some(vec![lore_tag.clone()])
            }
            _ => None,
        };
        if let Some(lines) = lines {
            stack.added.push((
                horizon_protocol::item::component::LORE,
                horizon_protocol::item::Component::Lore(lines),
            ));
        }
    }
    if s.data()
        .is_some_and(|d| d.other("!minecraft:lore").is_some())
    {
        stack.removed.push(horizon_protocol::item::component::LORE);
    }
    // The stack's custom rarity ("common", "uncommon", "rare", "epic" or 0..=3).
    if let Some(r) = s.data().and_then(|d| d.other("minecraft:rarity")) {
        let index = match r {
            horizon_core::nbt::Tag::String(s) => match &*s.to_string_lossy() {
                "common" => Some(0),
                "uncommon" => Some(1),
                "rare" => Some(2),
                "epic" => Some(3),
                _ => None,
            },
            horizon_core::nbt::Tag::Byte(b) if (0..=3).contains(b) => Some(*b as i32),
            horizon_core::nbt::Tag::Short(s) if (0..=3).contains(s) => Some(*s as i32),
            horizon_core::nbt::Tag::Int(i) if (0..=3).contains(i) => Some(*i),
            _ => None,
        };
        if let Some(index) = index {
            stack.added.push((
                horizon_protocol::item::component::RARITY,
                horizon_protocol::item::Component::Int(index),
            ));
        }
    }
    if s.data()
        .is_some_and(|d| d.other("!minecraft:rarity").is_some())
    {
        stack
            .removed
            .push(horizon_protocol::item::component::RARITY);
    }
    // `DataComponents.MAX_STACK_SIZE`: an int in 1..=99 on this stack, not the
    // item's default. A removed component falls back to that default.
    if s.data()
        .is_some_and(|d| d.other("!minecraft:max_stack_size").is_some())
    {
        stack
            .removed
            .push(horizon_protocol::item::component::MAX_STACK_SIZE);
    } else if let Some(horizon_core::nbt::Tag::Int(n)) =
        s.data().and_then(|d| d.other("minecraft:max_stack_size"))
        && (1..=99).contains(n)
    {
        stack.added.push((
            horizon_protocol::item::component::MAX_STACK_SIZE,
            horizon_protocol::item::Component::Int(*n),
        ));
    }
    // The component as loaded, so a translatable name stays one.
    if let Some(name) = s.data().and_then(|d| d.other("minecraft:item_name")) {
        stack.added.push((
            horizon_protocol::item::component::ITEM_NAME,
            horizon_protocol::item::Component::Text(name.clone()),
        ));
    }
    // The model a pack or mod picks for this stack, which the client's item model reads.
    if let Some(model) = s
        .data()
        .and_then(|d| crate::save::text(d.other("minecraft:item_model")))
    {
        stack.added.push((
            horizon_protocol::item::component::ITEM_MODEL,
            horizon_protocol::item::Component::Ident(model),
        ));
    }
    // The style a pack or mod picks for this stack's tooltip sprites.
    if s.data()
        .is_some_and(|d| d.other("!minecraft:tooltip_style").is_some())
    {
        if !stack
            .removed
            .contains(&horizon_protocol::item::component::TOOLTIP_STYLE)
        {
            stack
                .removed
                .push(horizon_protocol::item::component::TOOLTIP_STYLE);
        }
    } else if let Some(style) = s.tooltip_style(None) {
        stack.added.push((
            horizon_protocol::item::component::TOOLTIP_STYLE,
            horizon_protocol::item::Component::Ident(style),
        ));
    }
    // `ResolvableProfile`: a player head's owner, by name, id and/or skin properties. Without it
    // the client draws a default head.
    if s.data()
        .is_some_and(|d| d.other("!minecraft:profile").is_some())
    {
        stack
            .removed
            .push(horizon_protocol::item::component::PROFILE);
    } else if let Some(profile) = s
        .data()
        .and_then(|d| d.other("minecraft:profile"))
        .and_then(profile_component)
    {
        stack
            .added
            .push((horizon_protocol::item::component::PROFILE, profile));
    }
    // Arbitrary NBT other mods and item models read back client-side
    // (`item_model.rs`'s `custom_data_at`), as vanilla's DataComponentPatch does.
    if let Some(tag @ horizon_core::nbt::Tag::Compound(_)) =
        s.data().and_then(|d| d.other("minecraft:custom_data"))
    {
        stack.added.push((
            horizon_protocol::item::component::CUSTOM_DATA,
            horizon_protocol::item::Component::Nbt(tag.clone()),
        ));
    }
    if let Some(t) = s
        .data()
        .and_then(|d| d.other("minecraft:custom_model_data"))
    {
        stack.added.push((
            horizon_protocol::item::component::CUSTOM_MODEL_DATA,
            custom_model_data(t),
        ));
    }
    stack
}

/// `ResolvableProfile.CODEC` read from its saved form (a bare name, or a compound with `name`,
/// `id` and `properties`), for its stream codec.
fn profile_component(t: &horizon_core::nbt::Tag) -> Option<horizon_protocol::item::Component> {
    if !matches!(
        t,
        horizon_core::nbt::Tag::String(_) | horizon_core::nbt::Tag::Compound(_)
    ) {
        return None;
    }
    let p = crate::entity_nbt::profile_from_nbt(t)?;
    if t.get("name").is_some() && p.name.is_none()
        || t.get("id").is_some() && p.uuid.is_none()
        || t.get("model")
            .is_some_and(|v| !matches!(tag_text(v).as_deref(), Some("slim" | "wide")))
    {
        return None;
    }
    let profile = horizon_protocol::item::Profile {
        name: p.name,
        id: p.uuid,
        properties: p
            .properties
            .into_iter()
            .map(|p| (p.name, p.value, p.signature))
            .collect(),
        skin: horizon_protocol::item::SkinPatch {
            body: p.body,
            cape: p.cape,
            elytra: p.elytra,
            slim: p.slim,
        },
    };
    crate::item_sync::valid_profile(&profile)
        .then_some(horizon_protocol::item::Component::Profile(profile))
}

/// A player on the server: its name, id and profile properties.
pub(in super::super) type OnlineProfile = (String, u128, Vec<(String, String, Option<String>)>);

/// What Paper's `ResolvableProfile` resolution does before an item is sent: a head whose profile
/// has a name or an id but no properties takes the `textures` (and other properties) of the
/// player of that name or id who is on, so it shows their skin at once. `player` finds that
/// player by id or name (any case); the mods' property overrides are included. A head nobody on
/// the server wears is left to the client to resolve.
pub(in super::super) fn resolve_profile(
    stack: &mut Stack,
    player: impl Fn(Option<u128>, Option<&str>) -> Option<OnlineProfile>,
) {
    for (kind, component) in &mut stack.added {
        if *kind != horizon_protocol::item::component::PROFILE {
            continue;
        }
        let horizon_protocol::item::Component::Profile(profile) = component else {
            continue;
        };
        if !profile.properties.is_empty() || (profile.name.is_none() && profile.id.is_none()) {
            continue;
        }
        if let Some((name, id, properties)) = player(profile.id, profile.name.as_deref()) {
            profile.name = Some(name);
            profile.id = Some(id);
            profile.properties = properties;
        }
    }
}

/// `CustomModelData.CODEC` read from its saved form, for its stream codec.
fn custom_model_data(t: &horizon_core::nbt::Tag) -> horizon_protocol::item::Component {
    use horizon_core::nbt::Tag;
    // NbtOps writes a list of ints or bytes as an int or byte array.
    let entries = |key: &str| -> Vec<Tag> {
        match t.get(key) {
            Some(Tag::List(l)) => l.clone(),
            Some(Tag::IntArray(a)) => a.iter().map(|v| Tag::Int(*v)).collect(),
            Some(Tag::ByteArray(a)) => a.iter().map(|v| Tag::Byte(*v as i8)).collect(),
            _ => Vec::new(),
        }
    };
    // `ARGB.as8BitChannel`.
    let channel = |v: f64| ((v as f32) * 255.0).floor() as i32 & 255;
    horizon_protocol::item::Component::CustomModelData {
        floats: entries("floats")
            .iter()
            .filter_map(|v| crate::save::float(Some(v)))
            .map(|v| v as f32)
            .collect(),
        flags: entries("flags")
            .iter()
            .filter_map(|v| crate::save::number(Some(v)))
            .map(|v| v != 0)
            .collect(),
        strings: entries("strings")
            .iter()
            .filter_map(|v| crate::save::text(Some(v)))
            .collect(),
        // `ExtraCodecs.RGB_COLOR_CODEC`: an int, or an opaque colour from three floats.
        colors: entries("colors")
            .iter()
            .filter_map(|v| match v {
                Tag::List(rgb) if rgb.len() == 3 => {
                    let c = |i: usize| crate::save::float(rgb.get(i)).map(channel);
                    Some(0xFF << 24 | c(0)? << 16 | c(1)? << 8 | c(2)?)
                }
                v => crate::save::number(Some(v)).map(|v| v as i32),
            })
            .collect(),
    }
}
