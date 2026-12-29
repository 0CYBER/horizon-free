//! Tag text output: `StringTagVisitor` (compact SNBT) and
//! `TextComponentTagVisitor` (the coloured form commands print).
use crate::text::{self, Style, Text};
use horizon_core::java_number::{double_to_string, float_to_string};
use horizon_core::nbt::{JavaString, SavedOrder, Tag, WriteOrder};
pub use horizon_world::snbt_text::{quote_and_escape, to_snbt};
use horizon_world::snbt_text::{quote_java_string, string_of};

// ---- the coloured form -----------------------------------------------------

/// Writer provenance for a live moving-piston command read, or its selected subtree.
#[derive(Clone, Copy)]
pub enum PistonPart {
    Entity,
    State,
    Properties,
    /// Any other block entity's whole compound (`BlockEntity.saveWithFullMetadata`).
    BlockEntity,
}

struct Pretty {
    indentation: String,
    result: Text,
    indent_depth: usize,
    depth: usize,
    piston: Option<PistonPart>,
    order: Option<SavedOrder>,
    entity_data: Option<SavedOrder>,
}
fn is_numeric(t: &Tag) -> bool {
    matches!(
        t,
        Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_) | Tag::Float(_) | Tag::Double(_)
    )
}
impl Pretty {
    fn lit(&mut self, s: &str, color: Option<u32>) {
        let t = match color {
            Some(c) => Text::styled(s, Style::color(c)),
            None => Text::literal(s),
        };
        self.result.push(t);
    }
    fn number(&mut self, s: &str, suffix: &str) {
        self.lit(s, Some(text::GOLD));
        if !suffix.is_empty() {
            self.lit(suffix, Some(text::RED));
        }
    }
    /// `TextComponentTagVisitor.visitString` and `handleEscapePretty`.
    fn quoted(&mut self, input: &JavaString, color: u32) {
        let q = quote_java_string(input);
        let (open, inner) = (&q[..1], &q[1..q.len() - 1]);
        self.lit(open, None);
        self.lit(inner, Some(color));
        self.lit(open, None);
    }
    fn array<T: std::fmt::Display>(&mut self, prefix: &str, items: &[T], suffix: &str) {
        self.lit("[", None);
        self.lit(prefix, Some(text::RED));
        self.lit(";", None);
        for (i, v) in items.iter().enumerate().take(128) {
            self.lit(" ", None);
            self.number(&v.to_string(), suffix);
            if i != items.len() - 1 {
                self.lit(",", None);
            }
        }
        if items.len() > 128 {
            self.lit("<...>", Some(text::GRAY));
        }
        self.lit("]", None);
    }
    fn sub(&mut self, tag: &Tag, indent: bool, index: usize) {
        let order = self.order.as_ref().map(|o| o.item(index).clone());
        self.sub_with(tag, indent, None, order);
    }
    fn sub_with(
        &mut self,
        tag: &Tag,
        indent: bool,
        piston: Option<PistonPart>,
        order: Option<SavedOrder>,
    ) {
        let previous_order = std::mem::replace(&mut self.order, order);
        let previous = std::mem::replace(&mut self.piston, piston);
        if indent {
            self.indent_depth += 1;
        }
        self.depth += 1;
        self.visit(tag);
        if indent {
            self.indent_depth -= 1;
        }
        self.depth -= 1;
        self.piston = previous;
        self.order = previous_order;
    }
    /// `TextComponentTagVisitor.visit`: the styled form used by commands.
    fn visit(&mut self, tag: &Tag) {
        match tag {
            Tag::End => {}
            Tag::Byte(v) => self.number(&v.to_string(), "b"),
            Tag::Short(v) => self.number(&v.to_string(), "s"),
            Tag::Int(v) => self.number(&v.to_string(), ""),
            Tag::Long(v) => self.number(&v.to_string(), "L"),
            Tag::Float(v) => self.number(&float_to_string(f32::from_bits(*v)), "f"),
            Tag::Double(v) => self.number(&double_to_string(f64::from_bits(*v)), "d"),
            Tag::String(s) => self.quoted(s, text::GREEN),
            Tag::ByteArray(a) => {
                let v: Vec<i8> = a.iter().map(|b| *b as i8).collect();
                self.array("B", &v, "b");
            }
            Tag::IntArray(a) => self.array("I", a, ""),
            Tag::LongArray(a) => self.array("L", a, "L"),
            Tag::List(l) => self.list(l),
            Tag::Compound(c) => self.compound(c),
        }
    }
    fn list(&mut self, l: &[Tag]) {
        if l.is_empty() {
            self.lit("[", None);
            self.lit("]", None);
        } else if self.depth >= 64 {
            self.lit("[", None);
            self.lit("<...>", Some(text::GRAY));
            self.lit("]", None);
        } else if l.len() >= 8 || l.iter().all(is_numeric) {
            self.lit("[", None);
            for (i, t) in l.iter().enumerate() {
                if i != 0 {
                    self.lit(",", None);
                    self.lit(" ", None);
                }
                self.sub(t, false, i);
            }
            self.lit("]", None);
        } else {
            self.lit("[", None);
            if !self.indentation.is_empty() {
                self.lit("\n", None);
            }
            let entry = self.indentation.repeat(self.indent_depth + 1);
            let spacing = if self.indentation.is_empty() {
                " "
            } else {
                "\n"
            };
            for (i, t) in l.iter().enumerate().take(128) {
                self.lit(&entry, None);
                self.sub(t, true, i);
                if i != l.len() - 1 {
                    self.lit(",", None);
                    self.lit(spacing, None);
                }
            }
            if l.len() > 128 {
                self.lit(&entry, None);
                self.lit("<...>", Some(text::GRAY));
            }
            if !self.indentation.is_empty() {
                self.lit("\n", None);
                let close = self.indentation.repeat(self.indent_depth);
                self.lit(&close, None);
            }
            self.lit("]", None);
        }
    }
    /// `TextComponentTagVisitor.visitCompound`: print fields with styled keys and separators.
    fn compound(&mut self, c: &horizon_core::nbt::Compound) {
        if c.is_empty() {
            self.lit("{", None);
            self.lit("}", None);
        } else if self.depth >= 64 {
            self.lit("{", None);
            self.lit("<...>", Some(text::GRAY));
            self.lit("}", None);
        } else {
            self.lit("{", None);
            if !self.indentation.is_empty() {
                self.lit("\n", None);
            }
            let entry = self.indentation.repeat(self.indent_depth + 1);
            let spacing = if self.indentation.is_empty() {
                " "
            } else {
                "\n"
            };
            let n = c.len();
            let entries = match self.piston {
                Some(part) => piston_hash_order(c, part),
                None => self
                    .order
                    .as_ref()
                    .filter(|o| !o.is_empty())
                    .map_or_else(|| java_hash_order(c), |o| o.entries(c)),
            };
            for (i, (k, v)) in entries.into_iter().enumerate() {
                self.lit(&entry, None);
                let key = string_of(k);
                if !key.is_empty()
                    && key
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-'))
                {
                    self.lit(&key, Some(text::AQUA));
                } else {
                    self.quoted(k, text::AQUA);
                }
                self.lit(":", None);
                self.lit(" ", None);
                let child = match (self.piston, key.as_str()) {
                    (Some(PistonPart::Entity), "blockState") => Some(PistonPart::State),
                    (Some(PistonPart::State), "properties") => Some(PistonPart::Properties),
                    _ => None,
                };
                let order = if self.depth == 0 && key == "data" && self.entity_data.is_some() {
                    self.entity_data.clone()
                } else {
                    self.order.as_ref().map(|o| o.child(k).clone())
                };
                self.sub_with(v, true, child, order);
                if i + 1 < n {
                    self.lit(",", None);
                    self.lit(spacing, None);
                }
            }
            if !self.indentation.is_empty() {
                self.lit("\n", None);
                let close = self.indentation.repeat(self.indent_depth);
                self.lit(&close, None);
            }
            self.lit("}", None);
        }
    }
}
fn hash_bucket(len: usize, key: &horizon_core::nbt::JavaString) -> usize {
    let mut capacity = 16usize;
    while len > capacity * 3 / 4 {
        capacity *= 2;
    }
    let h = key.0.iter().fold(0u32, |h, &ch| {
        h.wrapping_mul(31).wrapping_add(u32::from(ch))
    });
    ((h ^ (h >> 16)) as usize) & (capacity - 1)
}
fn piston_hash_order(
    c: &horizon_core::nbt::Compound,
    part: PistonPart,
) -> Vec<(&horizon_core::nbt::JavaString, &Tag)> {
    let mut entries: Vec<_> = c.iter().collect();
    match part {
        PistonPart::Entity => {
            // saveAdditional, then the base's components and saveMetadata.
            let fields = [
                "blockState",
                "facing",
                "progress",
                "extending",
                "source",
                "components",
                "id",
                "x",
                "y",
                "z",
            ];
            entries.sort_by_key(|(k, _)| {
                (
                    hash_bucket(c.len(), k),
                    fields
                        .iter()
                        .position(|s| *s == string_of(k))
                        .unwrap_or(fields.len()),
                )
            });
        }
        PistonPart::Properties => {
            // StateDefinition builds property codecs in sorted-name order.
            // DFU's nested map-pair encoder writes the second codec first.
            entries.sort_by_key(|(k, _)| (hash_bucket(c.len(), k), std::cmp::Reverse(*k)));
        }
        PistonPart::State => return java_hash_order(c),
        PistonPart::BlockEntity => {
            // saveAdditional's fields, then `components`, then saveMetadata's
            // id and position; the fields keep the default order among them.
            const METADATA: [&str; 5] = ["components", "id", "x", "y", "z"];
            let mut entries = java_hash_order(c);
            entries.sort_by_key(|(k, _)| {
                let key = string_of(k);
                (
                    hash_bucket(c.len(), k),
                    METADATA.iter().position(|m| *m == key).map_or(0, |i| i + 1),
                )
            });
            return entries;
        }
    }
    entries
}
/// The iteration order of the `HashMap<String, Tag>` a `CompoundTag` holds,
/// for a map that grew to its size by insertion: buckets by
/// `HashMap.hash(String.hashCode())`, keys sharing a bucket in key order.
pub fn java_hash_order(
    c: &horizon_core::nbt::Compound,
) -> Vec<(&horizon_core::nbt::JavaString, &Tag)> {
    // Keys sharing a bucket iterate in insertion order: the order vanilla's
    // savers write them, as far as it is known here.
    const WRITE_ORDER: &[&str] = &[
        // ItemStack.CODEC.
        "id",
        "count",
        "components",
        // Entity.saveWithoutId (before addAdditionalSaveData).
        "Pos",
        "Motion",
        "Rotation",
        "fall_distance",
        "Fire",
        "Air",
        "OnGround",
        "Invulnerable",
        "PortalCooldown",
        "invulnerable_time",
        "UUID",
        "CustomName",
        "CustomNameVisible",
        "Silent",
        "NoGravity",
        "Glowing",
        "TicksFrozen",
        "HasVisualFire",
        "Tags",
        "data",
        // LivingEntity.addAdditionalSaveData.
        "Health",
        "HurtTime",
        "DeathTime",
        "AbsorptionAmount",
        "current_impulse_context_reset_grace_time",
        "current_explosion_impact_pos",
        "attributes",
        "active_effects",
        "FallFlying",
        "sleeping_pos",
        "Brain",
        "last_hurt_by_player",
        "last_hurt_by_player_memory_time",
        "last_hurt_by_mob",
        "ticks_since_last_hurt_by_mob",
        "equipment",
        "locator_bar_icon",
        // Mob.addAdditionalSaveData.
        "CanPickUpLoot",
        "PersistenceRequired",
        "drop_chances",
        "leash",
        "home_radius",
        "home_pos",
        "LeftHanded",
        "DeathLootTable",
        "DeathLootTableSeed",
        "NoAI",
        // AgeableMob / Animal / TamableAnimal / NeutralMob.
        "Age",
        "ForcedAge",
        "AgeLocked",
        "InLove",
        "LoveCause",
        // ItemEntity (Health and Age above) and EvokerFangs (before Owner).
        "PickupDelay",
        "Thrower",
        "Warmup",
        // Shared by TamableAnimal, ItemEntity, Projectile and EvokerFangs.
        "Owner",
        "Sitting",
        "anger_end_time",
        "angry_at",
        // Projectile / AbstractHurtingProjectile.
        "LeftOwner",
        "HasBeenShot",
        "can_break",
        "acceleration_power",
        // Painting / BlockAttachedEntity / ItemFrame (before ArmorStand Invisible).
        "facing",
        "block_pos",
        "variant",
        "Item",
        "ItemRotation",
        "ItemDropChance",
        "Facing",
        // LargeFireball / WitherSkull.
        "ExplosionPower",
        "dangerous",
        // ArmorStand (Invisible also in ItemFrame).
        "Invisible",
        "Fixed",
        "Small",
        "ShowArms",
        "DisabledSlots",
        "NoBasePlate",
        "Marker",
        "Pose",
        // Mannequin.addAdditionalSaveData.
        "profile",
        "hidden_layers",
        "main_hand",
        "pose",
        "immovable",
        "description",
        "hide_description",
        // Display / Interaction.
        "transformation",
        "billboard",
        "interpolation_duration",
        "teleport_duration",
        "view_range",
        "shadow_radius",
        "shadow_strength",
        "width",
        "height",
        "glow_color_override",
        "brightness",
        "attack",
        "interaction",
        "response",
        // Zombie / Creeper.
        "IsBaby",
        "CanBreakDoors",
        "InWaterTime",
        "DrownedConversionTime",
        "powered",
        "Fuse",
        "ExplosionRadius",
        "ignited",
        // ExperienceOrb (Health and Age above).
        "Value",
        "Count",
        // PrimedTnt / MinecartTNT.
        "fuse",
        "block_state",
        "explosion_power",
        "explosion_speed_factor",
        "owner",
        // FallingBlockEntity.
        "BlockState",
        "Time",
        "DropItem",
        "HurtEntities",
        "FallHurtAmount",
        "FallHurtMax",
        "TileEntityData",
        "CancelDrop",
        // AbstractArrow / ThrownTrident / OminousItemSpawner.
        "life",
        "inBlockState",
        "shake",
        "inGround",
        "pickup",
        "damage",
        "crit",
        "PierceLevel",
        "SoundEvent",
        "item",
        "weapon",
        "DealtDamage",
        "spawn_item_after_ticks",
        // FireworkRocketEntity.
        "Life",
        "LifeTime",
        "FireworksItem",
        "ShotAtAngle",
        // ShulkerBullet.
        "Target",
        "Dir",
        "Steps",
        "TXD",
        "TYD",
        "TZD",
        // AbstractMinecart.
        "DisplayState",
        "DisplayOffset",
        "FlippedRotation",
        "HasTicked",
        // Entity.saveWithoutId (written after addAdditionalSaveData).
        "Passengers",
    ];
    // BlockEntity.saveMetadata writes the position after the entity's data.
    const AFTER: &[&str] = &["x", "y", "z"];
    let rank = |k: &horizon_core::nbt::JavaString| {
        let k = string_of(k);
        WRITE_ORDER
            .iter()
            .position(|w| *w == k)
            .or_else(|| {
                AFTER
                    .iter()
                    .position(|w| *w == k)
                    .map(|i| WRITE_ORDER.len() + 1 + i)
            })
            .unwrap_or(WRITE_ORDER.len())
    };
    let mut entries: Vec<_> = c.iter().collect();
    if let Some(component_rank) = text_component_rank(c) {
        entries.sort_by_key(|(k, _)| (hash_bucket(c.len(), k), component_rank(k)));
        return entries;
    }
    entries.sort_by_key(|(k, _)| (hash_bucket(c.len(), k), rank(k)));
    entries
}
/// `ComponentSerialization`'s write order for a compound that is a text
/// component: the contents' fields (`PlainTextContents`, `TranslatableContents`,
/// `KeybindContents`, `ScoreContents`, `SelectorContents`, `NbtContents` and its
/// data source, `ObjectContents`: its `AtlasSprite` or `PlayerSprite`, then
/// `fallback`), then `extra`, then `Style.Serializer`'s fields. A compound has
/// one kind of contents, so their fields share one list. A compound with any
/// other key, or with no contents key, is not one and keeps the default order.
fn text_component_rank(
    c: &horizon_core::nbt::Compound,
) -> Option<impl Fn(&horizon_core::nbt::JavaString) -> usize> {
    const ORDER: &[&str] = &[
        "text",
        "translate",
        "atlas",
        "sprite",
        "player",
        "hat",
        "fallback",
        "with",
        "keybind",
        "score",
        "selector",
        "nbt",
        "interpret",
        "plain",
        "separator",
        "block",
        "entity",
        "storage",
        "extra",
        "color",
        "shadow_color",
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
        "click_event",
        "hover_event",
        "insertion",
        "font",
    ];
    const CONTENTS: &[&str] = &[
        "text",
        "translate",
        "sprite",
        "player",
        "keybind",
        "score",
        "selector",
        "nbt",
    ];
    let position = |k: &horizon_core::nbt::JavaString| {
        let k = string_of(k);
        ORDER.iter().position(|w| *w == k)
    };
    let is_component = c
        .iter()
        .any(|(k, _)| CONTENTS.contains(&string_of(k).as_str()))
        && c.iter().all(|(k, _)| position(k).is_some());
    is_component
        .then_some(move |k: &horizon_core::nbt::JavaString| position(k).unwrap_or(ORDER.len()))
}
/// `NbtUtils.toPrettyComponent`: the coloured, unindented form.
pub fn pretty(tag: &Tag) -> Text {
    pretty_indented(tag, "")
}
pub fn pretty_indented(tag: &Tag, indentation: &str) -> Text {
    pretty_with(tag, indentation, None, None)
}
pub fn pretty_saved(tag: &Tag, order: &SavedOrder) -> Text {
    pretty_with(tag, "", Some(order.clone()), None)
}
/// Only the opaque `data` subtree has a recorded table. The other fields
/// retain Entity.saveWithoutId and the individual entity writers' order.
pub fn pretty_entity(tag: &Tag, data: &SavedOrder) -> Text {
    pretty_with(tag, "", None, Some(data.clone()))
}
fn pretty_with(
    tag: &Tag,
    indentation: &str,
    order: Option<SavedOrder>,
    entity_data: Option<SavedOrder>,
) -> Text {
    let mut p = Pretty {
        indentation: indentation.to_owned(),
        result: Text::empty(),
        indent_depth: 0,
        depth: 0,
        piston: None,
        order,
        entity_data,
    };
    p.visit(tag);
    p.result
}
/// Command-only writer order; ordinary pretty printing keeps its existing policy.
pub fn pretty_piston(tag: &Tag, part: PistonPart) -> Text {
    let mut p = Pretty {
        indentation: String::new(),
        result: Text::empty(),
        indent_depth: 0,
        depth: 0,
        piston: Some(part),
        order: None,
        entity_data: None,
    };
    p.visit(tag);
    p.result
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::parse_snbt;

    fn rt(s: &str) -> String {
        to_snbt(&parse_snbt(s).unwrap().0)
    }
    #[test]
    fn only_the_entity_payload_uses_its_recorded_collision_order() {
        let custom = horizon_core::nbt::parse_saved_snbt("{q:1,a:2}").unwrap().0;
        let entity =
            parse_snbt("{DeathTime:0s,Pos:[1d,2d,3d],Brain:{},Motion:[0d,0d,0d],data:{a:2,q:1}}")
                .unwrap()
                .0;
        let rendered = pretty_entity(&entity, custom.order()).plain();
        assert!(rendered.contains("data: {q: 1, a: 2}"));
        assert!(rendered.find("Pos:").unwrap() < rendered.find("DeathTime:").unwrap());
        assert!(rendered.find("Motion:").unwrap() < rendered.find("Brain:").unwrap());
        assert_eq!(
            pretty_saved(&entity, &SavedOrder::default()).plain(),
            pretty(&entity).plain()
        );
    }
    #[test]
    fn live_piston_writer_order_does_not_change_default_pretty() {
        let tag = parse_snbt(
            r#"{id:"minecraft:piston",blockState:{id:"minecraft:piston_head",properties:{facing:"east",short:"false",type:"normal"}},components:{},x:1,y:100,z:0,facing:5b,progress:0.0f,source:1b,extending:1b}"#,
        ).unwrap().0;
        let ordinary = r#"{blockState: {id: "minecraft:piston_head", properties: {facing: "east", short: "false", type: "normal"}}, components: {}, x: 1, facing: 5b, progress: 0.0f, y: 100, z: 0, id: "minecraft:piston", source: 1b, extending: 1b}"#;
        assert_eq!(pretty(&tag).plain(), ordinary);
        assert_eq!(
            pretty_piston(&tag, PistonPart::Entity).plain(),
            r#"{blockState: {id: "minecraft:piston_head", properties: {short: "false", facing: "east", type: "normal"}}, components: {}, x: 1, facing: 5b, progress: 0.0f, y: 100, z: 0, source: 1b, id: "minecraft:piston", extending: 1b}"#,
        );
        let state = tag.get("blockState").unwrap();
        assert_eq!(
            pretty_piston(state, PistonPart::State).plain(),
            r#"{id: "minecraft:piston_head", properties: {short: "false", facing: "east", type: "normal"}}"#,
        );
        let props = state.get("properties").unwrap();
        assert_eq!(
            pretty_piston(props, PistonPart::Properties).plain(),
            r#"{short: "false", facing: "east", type: "normal"}"#,
        );
        assert_eq!(
            pretty(props).plain(),
            r#"{facing: "east", short: "false", type: "normal"}"#
        );
        assert_eq!(pretty(&tag).plain(), ordinary);
    }
    #[test]
    fn a_text_component_keeps_the_codecs_order_in_a_shared_bucket() {
        // ComponentSerialization writes the contents, then `extra`, then the
        // style: `text` and `bold` share bucket 11; `keybind`, `extra` and
        // `underlined` bucket 7.
        let styled = parse_snbt(r#"{text:"Sum",color:"green",bold:1b}"#)
            .unwrap()
            .0;
        assert_eq!(
            pretty(&styled).plain(),
            r#"{color: "green", text: "Sum", bold: 1b}"#
        );
        let keybind = parse_snbt(r#"{underlined:1b,extra:["a"],keybind:"key.jump"}"#)
            .unwrap()
            .0;
        assert_eq!(
            pretty(&keybind).plain(),
            r#"{keybind: "key.jump", extra: ["a"], underlined: 1b}"#
        );
        // ObjectContents: `player` and `font` share bucket 15.
        let player = parse_snbt(r#"{font:"minecraft:uniform",player:{name:"alex"}}"#)
            .unwrap()
            .0;
        assert_eq!(
            pretty(&player).plain(),
            r#"{player: {name: "alex"}, font: "minecraft:uniform"}"#
        );
        // A compound with a key no text component has is not one: key order.
        let other = parse_snbt(r#"{text:"Sum",bold:1b,count:1}"#).unwrap().0;
        assert_eq!(
            pretty(&other).plain(),
            r#"{count: 1, bold: 1b, text: "Sum"}"#
        );
    }
    #[test]
    fn mannequin_compound_orders_pose_before_immovable_in_shared_bucket() {
        let tag = parse_snbt(
            r#"{AbsorptionAmount:0.0f,Air:300s,Brain:{memories:{}},DeathTime:0s,FallFlying:0b,Fire:0s,Health:20.0f,HurtTime:0s,Invulnerable:0b,Motion:[0.0d,0.0d,0.0d],OnGround:0b,PortalCooldown:0,Pos:[2.5d,100.0d,2.5d],Rotation:[0.0f,0.0f],UUID:[I;369,0,0,1],attributes:[],current_impulse_context_reset_grace_time:0,description:{text:"Guard"},hide_description:1b,immovable:1b,pose:"crouching",profile:{name:"alex"}}"#,
        )
        .unwrap()
        .0;
        let rendered = pretty(&tag).plain();
        let pose_idx = rendered.find("pose: \"crouching\"").unwrap();
        let immovable_idx = rendered.find("immovable: 1b").unwrap();
        assert!(
            pose_idx < immovable_idx,
            "expected `pose` before `immovable` in bucket 5, got: {rendered}"
        );
    }
    #[test]
    fn interaction_compound_orders_width_before_interaction_in_shared_bucket() {
        // `width` and `interaction` share a bucket at every table size;
        // `Interaction.addAdditionalSaveData` writes `width` first.
        let tag = parse_snbt(
            r#"{Air:300s,Fire:0s,Invulnerable:0b,Motion:[0.0d,0.0d,0.0d],OnGround:0b,PortalCooldown:0,Pos:[4.5d,100.0d,4.5d],Rotation:[0.0f,0.0f],UUID:[I;66,0,0,1],fall_distance:0.0d,height:1.25f,interaction:{player:[I;1,2,3,4],timestamp:9L},response:0b,width:1.0f}"#,
        )
        .unwrap()
        .0;
        assert_eq!(
            pretty(&tag).plain(),
            "{Motion: [0.0d, 0.0d, 0.0d], Invulnerable: 0b, fall_distance: 0.0d, Air: 300s, OnGround: 0b, PortalCooldown: 0, Rotation: [0.0f, 0.0f], Pos: [4.5d, 100.0d, 4.5d], response: 0b, Fire: 0s, width: 1.0f, interaction: {player: [I; 1, 2, 3, 4], timestamp: 9L}, UUID: [I; 66, 0, 0, 1], height: 1.25f}",
        );
    }
    #[test]
    fn compact_form_matches_vanilla() {
        assert_eq!(
            rt("{b:1b,a:\"x\",c:[1,2],d:1.5f,e:2d,f:3L,g:4s}"),
            "{a:\"x\",b:1b,c:[1,2],d:1.5f,e:2.0d,f:3L,g:4s}"
        );
        assert_eq!(rt("{\"a b\":1}"), "{\"a b\":1}");
        assert_eq!(rt("{true:1}"), "{\"true\":1}");
        assert_eq!(rt("[B;1b,2b]"), "[B;1B,2B]");
        assert_eq!(rt("[I;1,2]"), "[I;1,2]");
        assert_eq!(rt("[L;1L]"), "[L;1L]");
        assert_eq!(quote_and_escape("say \"hi\""), "'say \"hi\"'");
        assert_eq!(quote_and_escape("it's \"x\""), "\"it's \\\"x\\\"\"");
        assert_eq!(quote_and_escape("a\nb\\"), "\"a\\nb\\\\\"");
    }
    #[test]
    fn java_number_text() {
        assert_eq!(double_to_string(1.0), "1.0");
        assert_eq!(double_to_string(0.1), "0.1");
        assert_eq!(double_to_string(1.0e7), "1.0E7");
        assert_eq!(double_to_string(12345678.9), "1.23456789E7");
        assert_eq!(double_to_string(0.0001), "1.0E-4");
        assert_eq!(double_to_string(-3.5), "-3.5");
        assert_eq!(float_to_string(0.3), "0.3");
        assert_eq!(float_to_string(100.0), "100.0");
        assert_eq!(double_to_string(f64::NAN), "NaN");
    }
    #[test]
    fn command_text_keeps_opaque_keys_distinct_from_replacements_and_literal_escapes() {
        let tag = parse_snbt(
            r#"{"\uD800":"\uDC00","\uD801":{n:42s},"\uFFFD":2b,"\\uD800":"\\uDC00","\uD83D\uDE00":3L}"#,
        )
        .unwrap()
        .0;
        for text in [pretty(&tag).plain(), to_snbt(&tag)] {
            assert!(text.contains('\u{1f600}'));
            assert_eq!(parse_snbt(&text).unwrap().0, tag, "{text}");
        }
    }

    #[test]
    fn pretty_form_is_coloured_without_changing_text() {
        let tag = parse_snbt("{Pos:[1.5d,2.0d],id:\"minecraft:pig\",n:3b}")
            .unwrap()
            .0;
        let t = pretty(&tag);
        assert_eq!(
            t.plain(),
            "{Pos: [1.5d, 2.0d], id: \"minecraft:pig\", n: 3b}"
        );
        // keys aqua, strings green, numbers gold.
        let colors: Vec<_> = t.spans.iter().filter_map(|s| s.style.color).collect();
        assert!(colors.contains(&text::AQUA));
        assert!(colors.contains(&text::GREEN));
        assert!(colors.contains(&text::GOLD));
        let long = parse_snbt("{l:[{a:1},{b:2}]}").unwrap().0;
        assert_eq!(pretty(&long).plain(), "{l: [{a: 1}, {b: 2}]}");
    }
    #[test]
    fn mob_compound_orders_entity_living_mob_subclass_and_extra_fields() {
        // At table capacity 32 (13..=24 entries):
        // - bucket 15: `invulnerable_time` (Entity) before `TicksFrozen` (Entity)
        // - bucket 26: `attributes` (LivingEntity) before `PersistenceRequired` (Mob)
        //   before `DeathLootTable` (Mob)
        // - bucket 12: `PortalCooldown` (Entity) before `AbsorptionAmount` (LivingEntity)
        //   before `NoAI` (Mob) before `InWaterTime` (Zombie) before retained extra `Extra_v`
        let tag = parse_snbt(
            r#"{AbsorptionAmount:0.0f,Air:300s,Brain:{memories:{}},DeathLootTable:"minecraft:entities/zombie",DeathTime:0s,Extra_v:1b,FallFlying:0b,Fire:0s,Health:20.0f,HurtTime:0s,InWaterTime:5,Invulnerable:0b,Motion:[0.0d,0.0d,0.0d],NoAI:1b,OnGround:1b,PersistenceRequired:1b,PortalCooldown:0,Pos:[0.5d,64.0d,0.5d],Rotation:[0.0f,0.0f],TicksFrozen:10,UUID:[I;1,2,3,4],attributes:[],invulnerable_time:4}"#,
        )
        .unwrap()
        .0;
        let rendered = pretty(&tag).plain();
        let pos = |needle: &str| {
            rendered
                .find(needle)
                .unwrap_or_else(|| panic!("missing `{needle}` in: {rendered}"))
        };
        assert!(
            pos("invulnerable_time:") < pos("TicksFrozen:"),
            "expected `invulnerable_time` before `TicksFrozen` in bucket 15, got: {rendered}"
        );
        assert!(
            pos("attributes:") < pos("PersistenceRequired:")
                && pos("PersistenceRequired:") < pos("DeathLootTable:"),
            "expected `attributes` -> `PersistenceRequired` -> `DeathLootTable` in bucket 26, got: {rendered}"
        );
        assert!(
            pos("PortalCooldown:") < pos("AbsorptionAmount:")
                && pos("AbsorptionAmount:") < pos("NoAI:")
                && pos("NoAI:") < pos("InWaterTime:")
                && pos("InWaterTime:") < pos("Extra_v:"),
            "expected Entity -> LivingEntity -> Mob -> Zombie -> extra order in bucket 12, got: {rendered}"
        );
    }

    #[test]
    fn block_entity_metadata_follows_its_fields() {
        // A conduit's `/data get block`, as vanilla 26.3 printed it: `Target`
        // and `components` share a bucket, and saveAdditional wrote `Target` first.
        let tag = parse_snbt(
            r#"{id:"minecraft:conduit",x:4098,y:300,z:4098,components:{},Target:[I;1,2,3,4]}"#,
        )
        .unwrap()
        .0;
        assert_eq!(
            pretty_piston(&tag, PistonPart::BlockEntity).plain(),
            r#"{Target: [I; 1, 2, 3, 4], components: {}, x: 4098, y: 300, z: 4098, id: "minecraft:conduit"}"#,
        );
    }
}
