//! `EntityStorage.storeEntities` creates a fresh output for each entity.
//! The live writers have already decided which values survive. Replay their
//! field order on borrowed entries, including after loading an old compound.
use super::{Compound, JavaString, Tag, get_map, with_key_scratch};
use horizon_core::{
    java_hash_map::{JavaHashMap, JavaKey},
    nbt::{self, Limits, NamedTag, SavedTag, WriteOrder},
    random::java_string_hash,
};
use std::cmp::Ordering;

mod template;
pub use template::TemplateOrder;

/// Java String compares the original UTF-16 units, including unpaired surrogates.
#[derive(PartialEq, Eq)]
struct Key<'a>(&'a JavaString);

impl JavaKey for Key<'_> {
    fn java_hash(&self) -> i32 {
        let JavaString(units) = self.0;
        java_string_hash(units.iter().copied())
    }

    fn comparable_compare(&self, other: &Self) -> Option<Ordering> {
        Some(self.0.cmp(other.0))
    }

    fn tie_break(&self, other: &Self) -> Ordering {
        self.0.cmp(other.0)
    }
}

// Both the borrowed chunk writer and the owned command result must insert
// these fields in the same order. A later CompoundTag.copy can reorder them.
struct Output<F>(F);

impl<F: FnMut(&str)> Output<F> {
    fn fields(&mut self, names: &str) {
        for name in names.split_ascii_whitespace() {
            (self.0)(name);
        }
    }

    /// `Entity.saveAsPassenger` and `Entity.saveWithoutId`.
    fn entity(&mut self, id: &str) {
        self.fields("id Pos Motion Rotation fall_distance Fire Air OnGround Invulnerable PortalCooldown invulnerable_time UUID CustomName CustomNameVisible Silent NoGravity Glowing TicksFrozen HasVisualFire Tags data");
        self.additional(id.strip_prefix("minecraft:").unwrap_or(id));
        self.fields("Passengers");
    }

    /// `LivingEntity.addAdditionalSaveData`.
    fn living(&mut self) {
        self.fields("Health HurtTime DeathTime AbsorptionAmount current_impulse_context_reset_grace_time current_explosion_impact_pos attributes active_effects FallFlying sleeping_pos Brain last_hurt_by_player last_hurt_by_player_memory_time last_hurt_by_mob ticks_since_last_hurt_by_mob equipment locator_bar_icon");
    }

    /// `Mob.addAdditionalSaveData`, then the animal or monster subclass.
    fn mob(&mut self, id: &str) {
        self.living();
        self.fields("CanPickUpLoot PersistenceRequired drop_chances leash home_radius home_pos LeftHanded DeathLootTable DeathLootTableSeed NoAI");
        // AgeableMob, Animal, TamableAnimal. Some subclasses share field
        // names but write them at a different point (notably Fox.Sitting).
        if id == "tadpole" {
            // AbstractFish writes this before Tadpole's Age and AgeLocked.
            self.fields("FromBucket");
        }
        self.fields("Age ForcedAge AgeLocked InLove LoveCause");
        match id {
            "wolf" | "cat" | "parrot" | "nautilus" | "zombie_nautilus" => {
                self.fields("Owner Sitting")
            }
            "horse" | "donkey" | "mule" | "llama" | "trader_llama" | "skeleton_horse"
            | "zombie_horse" | "camel" | "camel_husk" => {
                self.fields("EatingHaystack Bred Temper Tame Owner ChestedHorse Items");
            }
            "zombie" | "zombie_villager" | "drowned" | "husk" | "frostbite"
            | "zombified_piglin" => {
                self.fields("IsBaby CanBreakDoors DrownedConversionTime InWaterTime FrostbiteConversionTime FreezingTime");
            }
            "pillager" | "vindicator" | "ravager" | "evoker" | "illusioner" | "witch" => {
                self.fields("patrol_target PatrolLeader Patrolling Wave CanJoinRaid RaidId");
            }
            "villager" | "wandering_trader" => self.fields("Offers Inventory"),
            "piglin" | "piglin_brute" | "hoglin" => {
                self.fields("IsImmuneToZombification TimeInOverworld");
            }
            "cod" | "salmon" | "tropical_fish" | "pufferfish" => self.fields("FromBucket"),
            _ => {}
        }
        self.fields(match id {
            "cow" | "frog" => "variant sound_variant",
            "pig" => "variant sound_variant item_based_steering",
            "strider" => "item_based_steering",
            "zombie_nautilus" => "variant",
            "mooshroom" => "variant sound_variant Type stew_effects",
            "chicken" => "IsChickenJockey EggLayTime variant sound_variant",
            "sheep" => "Sheared Color",
            "rabbit" => "RabbitType MoreCarrotTicks",
            "cat" => "variant sound_variant CollarColor",
            "wolf" => "CollarColor variant anger_end_time angry_at sound_variant",
            "ocelot" => "Trusting",
            "fox" => "Trusted Sleeping Type Sitting Crouching",
            "panda" => "MainGene HiddenGene",
            "goat" => "IsScreamingGoat HasLeftHorn HasRightHorn",
            "horse" | "parrot" | "tropical_fish" => "Variant",
            "llama" => "Variant Strength",
            "trader_llama" => "Variant Strength DespawnDelay",
            "skeleton_horse" => "SkeletonTrap SkeletonTrapTime",
            "camel" | "camel_husk" => "LastPoseTick",
            "bat" => "BatFlags",
            "turtle" => "home_pos has_egg",
            "armadillo" => "state scute_time",
            "bee" => "hive_pos flower_pos HasNectar HasStung TicksSincePollination CannotEnterHiveTicks CropsGrownSincePollination anger_end_time angry_at",
            "axolotl" => "Variant FromBucket",
            "dolphin" => "GotFish Moistness",
            "salmon" => "type",
            "pufferfish" => "PuffState",
            "allay" => "Inventory listener DuplicationCooldown",
            "villager" => "VillagerData VillagerDataFinalized FoodLevel Gossips Xp LastRestock LastGossipDecay RestocksToday",
            "wandering_trader" => "DespawnDelay wander_target",
            "zombie_villager" => "VillagerData VillagerDataFinalized Offers Gossips ConversionTime ConversionPlayer Xp",
            "piglin" => "IsBaby CannotHunt Inventory",
            "hoglin" => "CannotBeHunted",
            "zoglin" => "IsBaby",
            "skeleton" => "StrayConversionTime FreezingTime",
            "bogged" => "sheared",
            "creeper" => "powered Fuse ExplosionRadius ignited",
            "slime" | "magma_cube" => "Size wasOnGround",
            "sulfur_cube" => "Size wasOnGround pickup_timer from_bucket fuse",
            "endermite" => "Lifetime",
            "glow_squid" => "DarkTicksRemaining",
            "ghast" => "ExplosionPower",
            "happy_ghast" => "still_timeout",
            "iron_golem" => "PlayerCreated anger_end_time angry_at",
            "snow_golem" => "Pumpkin",
            "copper_golem" => "next_weather_age weather_state",
            "enderman" => "carriedBlockState anger_end_time angry_at",
            "zombified_piglin" | "polar_bear" => "anger_end_time angry_at",
            "pillager" => "Inventory",
            "vindicator" => "Johnny",
            "ravager" => "AttackTick StunTick RoarTick",
            "evoker" | "illusioner" => "SpellTicks",
            "vex" => "bound_pos life_ticks owner",
            "phantom" => "anchor_pos size",
            "shulker" => "AttachFace Peek Color",
            "warden" => "anger listener",
            "wither" => "Invul",
            "ender_dragon" => "DragonPhase DragonDeathTime sitting_damage_received",
            _ => "",
        });
    }

    /// `Entity.addAdditionalSaveData`: the class, not the incoming key set,
    /// determines which fields this writer owns.
    fn additional(&mut self, id: &str) {
        match id {
            "armor_stand" => {
                self.living();
                self.fields("Invisible Small ShowArms DisabledSlots NoBasePlate Marker Pose");
            }
            "mannequin" => {
                self.living();
                self.fields("profile hidden_layers main_hand pose immovable description hide_description");
            }
            "item" => self.fields("Health Age PickupDelay Thrower Owner Item"),
            "experience_orb" => self.fields("Health Age Value Count"),
            "item_frame" | "glow_item_frame" => {
                self.fields("block_pos Item ItemRotation ItemDropChance Facing Invisible Fixed");
            }
            "painting" => self.fields("facing block_pos variant"),
            "cushion" => self.fields("block_pos color"),
            "tnt" => self.fields("fuse block_state explosion_power owner"),
            "evoker_fangs" => self.fields("Warmup Owner"),
            "falling_block" => self.fields("BlockState Time DropItem HurtEntities FallHurtAmount FallHurtMax TileEntityData CancelDrop"),
            "ominous_item_spawner" => self.fields("item spawn_item_after_ticks"),
            "end_crystal" => self.fields("beam_target ShowBottom"),
            "area_effect_cloud" => self.fields("Age Duration WaitTime ReapplicationDelay DurationOnUse RadiusOnUse RadiusPerTick Radius custom_particle Owner potion_contents potion_duration_scale"),
            "interaction" => self.fields("width height attack interaction response"),
            "item_display" | "text_display" | "block_display" => {
                self.fields("transformation billboard interpolation_duration teleport_duration view_range shadow_radius shadow_strength width height glow_color_override brightness");
                self.fields(match id {
                    "item_display" => "item item_display",
                    "text_display" => "text line_width background text_opacity shadow see_through default_background alignment",
                    _ => "block_state",
                });
            }
            id if id.ends_with("_boat") || id.ends_with("_raft") => {
                self.fields("leash LootTable LootTableSeed Items");
            }
            id if id == "minecart" || id.ends_with("_minecart") => {
                self.fields("DisplayState DisplayOffset FlippedRotation HasTicked");
                self.fields(match id {
                    "tnt_minecart" => "fuse explosion_power explosion_speed_factor",
                    "chest_minecart" | "hopper_minecart" => "LootTable LootTableSeed Items Enabled",
                    "furnace_minecart" => "PushX PushZ Fuel",
                    "command_block_minecart" => "Command SuccessCount TrackOutput LastOutput UpdateLastExecution LastExecution",
                    "spawner_minecart" => "Delay MinSpawnDelay MaxSpawnDelay SpawnCount MaxNearbyEntities RequiredPlayerRange SpawnRange SpawnData SpawnPotentials",
                    _ => "",
                });
            }
            "arrow" | "spectral_arrow" | "trident" | "firework_rocket" | "shulker_bullet"
            | "llama_spit" | "fireball" | "small_fireball" | "dragon_fireball" | "wither_skull"
            | "wind_charge" | "breeze_wind_charge" | "snowball" | "ice_ball" | "egg" | "ender_pearl"
            | "experience_bottle" | "splash_potion" | "lingering_potion" | "fishing_bobber" => {
                self.fields("Owner LeftOwner HasBeenShot can_break");
                self.fields(match id {
                    "arrow" | "spectral_arrow" | "trident" => "life inBlockState shake inGround pickup damage crit PierceLevel SoundEvent item weapon Duration DealtDamage",
                    "firework_rocket" => "Life LifeTime FireworksItem ShotAtAngle",
                    "shulker_bullet" => "Target Dir Steps TXD TYD TZD",
                    _ => "acceleration_power Item ExplosionPower dangerous",
                });
            }
            "marker" | "leash_knot" => {}
            "eye_of_ender" => self.fields("Item"),
            _ => self.mob(id),
        }
    }
}

enum Order {
    Chunk,
    Entity,
    Attribute,
    // Nested codec records such as ComponentSerialization's styled text.
    Codec,
    Fields(&'static str),
    List(&'static Order),
}

impl Order {
    fn write(&self, id: &str, emit: impl FnMut(&str)) {
        let mut out = Output(emit);
        match self {
            Self::Chunk => out.fields("DataVersion Entities Position"),
            Self::Entity => out.entity(id),
            Self::Attribute => out.fields("id base modifiers"),
            Self::Fields(names) => out.fields(names),
            Self::List(_) | Self::Codec => {}
        }
    }

    fn kind(&self, values: &Compound) -> String {
        if matches!(self, Self::Entity)
            && let Some(Tag::String(id)) = get_map(values, "id")
        {
            return id.to_string_lossy();
        }
        String::new()
    }

    fn child(&self, name: &JavaString) -> Option<&'static Self> {
        let is = |s: &str| name.0.len() == s.len() && name.0.iter().copied().eq(s.encode_utf16());
        match self {
            Self::Chunk if is("Entities") => Some(&Self::List(&Self::Entity)),
            Self::Entity if is("Passengers") => Some(&Self::List(&Self::Entity)),
            Self::Entity
                if is("CustomName") || is("text") || is("description") || is("LastOutput") =>
            {
                Some(&Self::Codec)
            }
            Self::Codec => Some(&Self::Codec),
            // AttributeInstance.Packed and AttributeModifier codecs.
            Self::Entity if is("attributes") => Some(&Self::List(&Self::Attribute)),
            Self::Attribute if is("modifiers") => {
                Some(&Self::List(&Self::Fields("id amount operation")))
            }
            // ItemBasedSteering.save, VillagerData, VibrationSystem.Data and
            // Transformation. Translation and right_rotation share a bucket.
            Self::Entity if is("item_based_steering") => {
                Some(&Self::Fields("boosting boost_time boost_time_total"))
            }
            Self::Entity if is("VillagerData") => Some(&Self::Fields("type profession level")),
            Self::Entity if is("listener") => Some(&Self::Fields("event selector event_delay")),
            Self::Entity if is("transformation") => Some(&Self::Fields(
                "translation left_rotation scale right_rotation",
            )),
            _ => None,
        }
    }

    /// Keep the existing SNBT writer order for nested, codec-owned fields
    /// without an entity-specific schema, including styled text and item stacks.
    fn codec_value(value: Tag) -> SavedTag {
        nbt::SavedOrder::copied_from(&value, &Self::Codec).capture_owned(value)
    }

    /// `Entity.saveAsPassenger` builds a separate output for each child.
    /// Transfer existing payloads without running CompoundTag.copy here.
    fn command_value(
        &self,
        tag: Tag,
        root: bool,
        custom: &super::EntityData,
        cursor: &mut usize,
    ) -> SavedTag {
        if matches!(self, Self::Codec) {
            return Self::codec_value(tag);
        }
        if let Self::List(child) = self {
            return match tag {
                Tag::List(items) => SavedTag::list(
                    items
                        .into_iter()
                        .map(|item| child.command_value(item, false, custom, cursor)),
                ),
                other => SavedTag::from_value(other),
            };
        }
        let data = if matches!(self, Self::Entity) {
            custom.matching(super::uuid(&tag), tag.get("data"), cursor)
        } else {
            None
        };
        let Tag::Compound(mut fields) = tag else {
            return SavedTag::from_value(tag);
        };
        let kind = self.kind(&fields);
        if root {
            fields.remove(&"id".into());
        }
        let mut out = SavedTag::default();
        self.write(&kind, |name| {
            let Some((key, value)) = with_key_scratch(name, |key| fields.remove_entry(key)) else {
                return;
            };
            let saved = if let Some(child) = self.child(&key) {
                child.command_value(value, false, custom, cursor)
            } else if name == "data"
                && let Some(data) = data
            {
                // Already passed through CustomData.CODEC. The command supplies
                // the next copy, so keep the owner's exact table here.
                data.order().capture_owned(value)
            } else {
                Self::codec_value(value)
            };
            out.put(key, saved);
        });
        for (key, value) in fields {
            out.put(key, Self::codec_value(value));
        }
        out
    }
}

/// `NbtPredicate.getEntityTagToCompare`: a fresh `Entity.saveWithoutId`
/// for the root, with `saveAsPassenger` (including id) for every rider.
pub fn command_entity_tag(tag: Tag, custom: &super::EntityData) -> SavedTag {
    Order::Entity.command_value(tag, true, custom, &mut 0)
}

impl WriteOrder for Order {
    /// Select the bucket traversal for the NBT writer. The writer emits
    /// the named tags after this method has supplied the borrowed entries.
    fn entries<'a>(&self, values: &'a Compound) -> Vec<(&'a JavaString, &'a Tag)> {
        if matches!(self, Self::Codec) {
            return crate::snbt::java_hash_order(values);
        }
        if matches!(self, Self::List(_)) {
            // A malformed list field containing a compound instead.
            return values.iter().collect();
        }
        let mut record = JavaHashMap::default();
        self.write(&self.kind(values), |name| {
            if let Some((key, value)) = with_key_scratch(name, |k| values.get_key_value(k)) {
                record.put(Key(key), value);
            }
        });
        // Keep unknown, modded and Horizon-only fields. A put for a field
        // already encountered does not move it within the Java map.
        if record.len() != values.len() {
            for (name, value) in values {
                record.put(Key(name), value);
            }
        }
        record
            .entries()
            .map(|(key, &value)| (key.0, value))
            .collect()
    }

    fn field(&self, name: &JavaString) -> Option<&dyn WriteOrder> {
        self.child(name).map(|child| child as &dyn WriteOrder)
    }

    fn element(&self, _: usize) -> Option<&dyn WriteOrder> {
        match self {
            Self::List(item) => Some(*item),
            Self::Codec => Some(self),
            _ => None,
        }
    }
}

/// Encode an entity-region record. Restrict this traversal to the entity
/// folder so that arbitrary NBT with similar-looking keys is unaffected.
pub fn write_entity_chunk_into(
    root: &NamedTag,
    limits: Limits,
    out: &mut Vec<u8>,
) -> Result<(), nbt::Error> {
    nbt::write_named_ordered_into(root, limits, out, &Order::Chunk)
}

/// A sparse overlay on the modeled fields. Passengers are resolved on
/// the final tree, after filtering, transfers and late UUID repairs.
struct CustomOrder<'a> {
    base: &'static Order,
    data: Option<&'a nbt::SavedOrder>,
    children: std::collections::HashMap<usize, Self>,
}

impl<'a> CustomOrder<'a> {
    fn new(
        tree: &Tag,
        base: &'static Order,
        custom: &'a super::EntityData,
        cursor: &mut usize,
        remaining: usize,
    ) -> Self {
        let mut order = Self {
            base,
            data: None,
            children: Default::default(),
        };
        if remaining == 0 {
            return order;
        }
        let field = if matches!(base, Order::Chunk) {
            "Entities"
        } else {
            order.data = custom
                .matching(super::uuid(tree), tree.get("data"), cursor)
                .map(|tag| tag.order());
            "Passengers"
        };
        if let Some(Tag::List(children)) = tree.get(field) {
            for (index, item) in children.iter().enumerate() {
                let child = Self::new(item, &Order::Entity, custom, cursor, remaining - 1);
                if child.data.is_some() || !child.children.is_empty() {
                    order.children.insert(index, child);
                }
            }
        }
        order
    }
}

impl WriteOrder for CustomOrder<'_> {
    fn entries<'a>(&self, values: &'a Compound) -> Vec<(&'a JavaString, &'a Tag)> {
        self.base.entries(values)
    }
    fn field(&self, name: &JavaString) -> Option<&dyn WriteOrder> {
        if name.0 == super::CUSTOM_DATA_NAME
            && let Some(data) = self.data
        {
            return Some(data);
        }
        let children = if matches!(self.base, Order::Chunk) {
            "Entities"
        } else {
            "Passengers"
        };
        if !self.children.is_empty() && name.0.iter().copied().eq(children.encode_utf16()) {
            return Some(self);
        }
        self.base.field(name)
    }
    fn element(&self, index: usize) -> Option<&dyn WriteOrder> {
        match self.children.get(&index) {
            Some(child) => Some(child),
            None => Some(&Order::Entity),
        }
    }
}

pub fn write_entity_chunk_with_data(
    root: &NamedTag,
    custom: &super::EntityData,
    limits: Limits,
    out: &mut Vec<u8>,
) -> Result<(), nbt::Error> {
    if custom.is_empty() {
        return write_entity_chunk_into(root, limits, out);
    }
    let order = CustomOrder::new(&root.tag, &Order::Chunk, custom, &mut 0, limits.max_depth);
    nbt::write_named_ordered_into(root, limits, out, &order)
}
