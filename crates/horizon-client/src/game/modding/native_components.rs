//! Native item data component helpers.
use super::Game;
use horizon_client::items::ItemStack;
use horizon_core::nbt::Tag;

/// Failure to access a native item component.
#[derive(Debug)]
pub enum NativeComponentError {
    UnknownType,
    InvalidValue(horizon_protocol::Error),
}
impl std::fmt::Display for NativeComponentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownType => f.write_str("unregistered component type"),
            Self::InvalidValue(error) => write!(f, "invalid component value: {error}"),
        }
    }
}
impl std::error::Error for NativeComponentError {}

/// Use the attack calculations with a private RNG snapshot, never the world's live source.
fn stack_attack_bonus_preview(
    enchantments: &horizon_items::enchant::Enchantments,
    stack: &ItemStack,
    ctx: &horizon_items::enchant::EffectContext<'_>,
    random: &horizon_core::random::LegacyRandom,
    base: f32,
) -> f32 {
    let mut random = random.clone();
    let enchanted =
        super::enchant_effects::stack_enchanted_damage(enchantments, stack, ctx, &mut random, base)
            - base;
    let (fall, flying) = ctx.direct_motion.unwrap_or_default();
    let smash = if &*stack.item == "minecraft:mace" && super::mace::can_smash(fall, flying) {
        super::mace::stack_smash_damage(enchantments, stack, fall, ctx, &mut random)
    } else {
        0.0
    };
    enchanted + smash
}

impl Game<'_> {
    /// Metadata backing ItemResource::damageable through the gameplay property path.
    pub(in crate::game) fn item_resource_damageable(&self, stack: &ItemStack) -> bool {
        horizon_client::stations::is_damageable(self.items(), stack)
    }
    /// Metadata backing ItemResource::foil through the gameplay property path.
    pub(in crate::game) fn item_resource_foil(&self, stack: &ItemStack) -> bool {
        stack.has_foil(
            self.items()
                .enchantments
                .props(&stack.item)
                .and_then(|p| p.glint),
        )
    }
    /// Metadata backing ItemResource::repairable through the gameplay property path.
    pub(in crate::game) fn item_resource_repairable(
        &self,
        stack: &ItemStack,
        material: mod_api::ItemKey,
    ) -> bool {
        let Some(id) = mod_api::__private::item_key_id(material) else {
            return false;
        };
        let Some(item) = self.items().get(id) else {
            return false;
        };
        let material = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.id.clone(),
            count: 1,
            damage: 0,
            extra: None,
        };
        horizon_client::stations::is_valid_repair_item(
            &self.items().enchantments,
            self.items(),
            stack,
            &material,
        )
    }
    /// Item `item`'s default value of component `component`, in its prototype
    /// (`Item.components().get`): `minecraft:max_damage` on an iron sword is `250`, data
    /// packs' and native mods' changes included. Read from the item report's JSON, so a
    /// number is an `Int`, `Long` or `Double` and a boolean a `Byte`. None where the item
    /// hasn't the component, and for an unknown item.
    pub(super) fn item_default_component(
        &self,
        item: mod_api::ItemKey,
        component: &str,
    ) -> Option<Tag> {
        let item = mod_api::__private::item_key_id(item)?;
        let prototype = self.pack.item_renderer.models.prototypes.get(item)?;
        Some(horizon_client::scoreboard::json_to_tag(
            prototype.get(component)?,
        ))
    }
    /// Item `item`'s cooking-fuel burn time in ticks (`FuelValues.burnDuration` of its `cooking_fuel`
    /// component, the data pack's context int provider resolved), None where it is no fuel. API
    /// @API:item_components@.
    pub(super) fn item_burn_time(&self, item: mod_api::ItemKey) -> Option<i32> {
        let item = mod_api::__private::item_key_id(item)?;
        let (time, _) = self.items().get(item)?.fuel.as_ref()?;
        Some(self.active_providers().int_value(time))
    }
    /// Item `item`'s chance to raise a composter's level (its `compostable` component's layers provider
    /// resolved), None where it is not compostable. API @API:item_components@.
    pub(super) fn item_compost_chance(&self, item: mod_api::ItemKey) -> Option<f32> {
        let item = mod_api::__private::item_key_id(item)?;
        let layers = self.items().get(item)?.compostable.as_ref()?;
        Some(self.active_providers().layer_chance(layers))
    }
    /// The slot `stack` is equipped to (`Equippable.slot`) after its component patch, behind
    /// `ItemResource::equippable_slot`, through the opaque backend. API @API:item_components@.
    pub(in crate::game) fn item_equippable_slot(&self, stack: &ItemStack) -> Option<String> {
        horizon_client::item_sync::equippable_slot(stack, self.items())
    }
    /// `JukeboxSong.fromStack`: the resolved jukebox song facts for `stack`'s effective
    /// `minecraft:jukebox_playable` component on both sides, without playing anything.
    pub(in crate::game) fn jukebox_song(
        &self,
        stack: &ItemStack,
    ) -> Option<mod_api::JukeboxSongInfo> {
        resolve_jukebox_song(
            stack,
            self.items(),
            self.remote.as_ref().map(|r| &*r.registries),
        )
    }
    /// `InstrumentItem.getUseDuration`: effective named or inline instrument; no instrument means zero.
    pub(in crate::game) fn native_item_instrument_duration(&self, stack: &ItemStack) -> i32 {
        if !stack.carries_component(self.items().get(&stack.item), "minecraft:instrument") {
            return 0;
        }
        if let Some(value) = stack
            .data()
            .and_then(|data| data.other("minecraft:instrument"))
        {
            return match value {
                Tag::String(id) => self
                    .items()
                    .instruments
                    .get(&id.to_string_lossy())
                    .map_or(0, |value| value.use_ticks()),
                _ => value
                    .get("use_duration")
                    .and_then(horizon_items::properties::component_float)
                    .map_or(0, horizon_items::items::instrument_use_ticks),
            };
        }
        let Some(value) = self
            .pack
            .item_renderer
            .models
            .prototypes
            .get(&*stack.item)
            .and_then(|item| item.get("minecraft:instrument"))
        else {
            return 0;
        };
        match value.as_str() {
            Some(id) => self
                .items()
                .instruments
                .get(id)
                .map_or(0, |value| value.use_ticks()),
            None => value
                .get("use_duration")
                .and_then(serde_json::Value::as_f64)
                .map_or(0, |seconds| {
                    horizon_items::items::instrument_use_ticks(seconds as f32)
                }),
        }
    }
    /// `ItemStack.getUseDuration`, behind ItemResource's read; gameplay owns the Part call.
    pub(in crate::game) fn item_resource_use_duration(&self, stack: &ItemStack) -> Option<i32> {
        self.items().get(&stack.item)?;
        Some(self.use_duration(stack))
    }
    /// `ItemStack.getUseAnimation` for the mod's stack read.
    pub(in crate::game) fn item_stack_use_animation(
        &self,
        stack: &ItemStack,
    ) -> Option<horizon_core::use_animation::UseAnimation> {
        self.items().get(&stack.item)?;
        Some(self.item_use_animation(stack))
    }
    /// `IItemExtension.getCreatorModId`, behind ItemResource's read: the item
    /// id's namespace, or what the item's `creator_mod_id` Part answers.
    pub(in crate::game) fn item_resource_creator_mod_id(
        &self,
        stack: &ItemStack,
    ) -> Option<String> {
        self.items().get(&stack.item)?;
        let namespace = stack.item.split_once(':').map_or("minecraft", |(ns, _)| ns);
        let mut mod_id = Some(namespace.to_owned());
        if mod_api::__private::item_listens(mod_api::HookId::CreatorModId, &stack.item) {
            self.native_creator_mod_id(stack, &mut mod_id);
        }
        mod_id
    }
    /// `ItemStack.isBarVisible`, `getBarWidth`, `getBarColor`, before client-only hooks.
    pub(in crate::game) fn item_resource_bar(&self, stack: &ItemStack) -> Option<mod_api::ItemBar> {
        use super::api_values::TryIntoApi;
        let snapshot = stack.try_into_api().ok()?;
        let resource = mod_api::ItemResource::of(&snapshot);
        let component = |id| {
            resource.value(
                self,
                &mod_api::ComponentId::new(id).expect("built-in component"),
            )
        };
        if self.items().get(&stack.item)?.bundle {
            let contents = component("minecraft:bundle_contents")?;
            let patch = Tag::compound([("minecraft:bundle_contents", contents)]);
            let (damage, extra) = horizon_items::item_data::decode_components(Some(&patch));
            let effective = ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: stack.item.clone(),
                count: 1,
                damage,
                extra,
            };
            let (width, color) =
                horizon_items::bundle::Contents::of(self.items(), &effective)?.bar()?;
            return Some(mod_api::ItemBar { width, color });
        }
        if !resource.damageable(self) {
            return None;
        }
        let max_damage = component("minecraft:max_damage")
            .as_ref()
            .and_then(horizon_items::properties::component_int)?;
        let damage = component("minecraft:damage")
            .as_ref()
            .and_then(horizon_items::properties::component_int)?;
        horizon_items::properties::damage_bar(damage, max_damage)
            .try_into_api()
            .unwrap()
    }
    /// Actor state shared by detached stack queries, without swapping equipment or players.
    fn item_combat_actor(&self, actor: mod_api::LivingRef) -> Option<(bool, bool, f64, bool)> {
        use super::commands::Target;
        let target = self.native_living_read_target(actor)?;
        Some(match target {
            Target::Player => {
                let p = self.player.as_ref()?;
                (true, self.creative, p.fall_distance, p.fall_flying)
            }
            Target::Guest(conn) => {
                let guest = self.command_guest(conn)?;
                let p = guest.motion.as_ref()?;
                (true, guest.creative(), p.fall_distance, p.fall_flying)
            }
            Target::Mob(id) => {
                let mob = self.mobs.iter().find(|m| m.id == id && !m.removed)?;
                (false, false, mob.fall_distance, mob.extra.fall_flying)
            }
            Target::Stand(_) | Target::Dragon(_) => (false, false, 0.0, false),
            _ => return None,
        })
    }
    /// Effective components, including defaults and removals, in the gameplay component view.
    pub(in crate::game) fn item_combat_component(
        &self,
        stack: &ItemStack,
        id: &str,
    ) -> Option<serde_json::Value> {
        self.pack
            .item_renderer
            .models
            .components_view(&horizon_client::item_render::stack_view_shared(stack))
            .get(id)
            .cloned()
    }
    pub(in crate::game) fn item_resource_entity_attack_range(
        &self,
        stack: &ItemStack,
        attacker: mod_api::LivingRef,
    ) -> Option<mod_api::ItemAttackRange> {
        self.items().get(&stack.item)?;
        let (player, creative, _, _) = self.item_combat_actor(attacker)?;
        let default =
            self.living_attribute_value(attacker, "minecraft:entity_interaction_range")?;
        Some(self.stack_attack_range(Some(stack), player, creative, default))
    }
    pub(in crate::game) fn item_resource_damage_source(
        &self,
        stack: &ItemStack,
        attacker: mod_api::LivingRef,
    ) -> Option<mod_api::ItemDamageSource> {
        self.items().get(&stack.item)?;
        let (player, _, fall, flying) = self.item_combat_actor(attacker)?;
        let name = self.stack_melee_damage_type(Some(stack), (fall, flying), player);
        self.health_resources.damage.id(&name)?;
        Some(mod_api::ItemDamageSource {
            damage_type: mod_api::Identifier::parse(&name).ok()?,
            direct: Some(attacker.entity()),
            causing: Some(attacker.entity()),
            position: None,
        })
    }
    pub(in crate::game) fn item_resource_can_be_hurt_by(
        &self,
        stack: &ItemStack,
        source: &mod_api::ItemDamageSource,
    ) -> Option<bool> {
        self.stack_can_be_hurt_by(stack, &source.damage_type.to_string())
    }
    /// `ItemStack.canBeHurtBy`, shared by armour wear and detached stack reads.
    pub(in crate::game) fn stack_can_be_hurt_by(
        &self,
        stack: &ItemStack,
        name: &str,
    ) -> Option<bool> {
        self.items().get(&stack.item)?;
        stack_can_be_hurt_by(
            &self.pack.item_renderer.models,
            &self.health_resources.damage,
            stack,
            name,
        )
    }

    /// Materialize the effective enchantments for both attacks and detached previews.
    pub(in crate::game) fn item_combat_stack(&self, stack: &ItemStack) -> ItemStack {
        // Inside one strike (`pvp_strike`) the view of the held stack is built once;
        // the next ask for a stack the same in every field takes it.
        if let Some(kept) = horizon_client::stack_memo::strike::kept(stack) {
            debug_assert!(
                horizon_client::stack_memo::same_stack(&kept, &self.item_combat_stack_built(stack)),
                "the kept combat view differs from a built one"
            );
            return kept;
        }
        // Across strikes the view of the same weapon at any damage is kept (a sword wears with every hit).
        let models = self.pack.item_renderer.generation();
        let built = match horizon_client::stack_memo::combat::kept(stack, models) {
            Some(kept) => {
                debug_assert!(
                    horizon_client::stack_memo::same_stack(
                        &kept,
                        &self.item_combat_stack_built(stack)
                    ),
                    "the combat view kept across strikes differs from a built one"
                );
                kept
            }
            None => {
                let built = self.item_combat_stack_built(stack);
                horizon_client::stack_memo::combat::keep(stack, models, &built);
                built
            }
        };
        horizon_client::stack_memo::strike::keep(stack, &built);
        built
    }

    /// [`Self::item_combat_stack`], built from the stack's components now.
    fn item_combat_stack_built(&self, stack: &ItemStack) -> ItemStack {
        let mut effective = stack.clone();
        let enchantments = self
            .item_combat_component(stack, "minecraft:enchantments")
            .unwrap_or_else(|| serde_json::json!({}));
        let tag = horizon_client::scoreboard::json_to_tag(
            &serde_json::json!({"minecraft:enchantments": enchantments}),
        );
        let (_, extra) = horizon_items::item_data::decode_components(Some(&tag));
        effective.data_mut().enchantments =
            extra.map_or_else(Vec::new, |data| data.enchantments.clone());
        effective
    }
    pub(in crate::game) fn item_resource_attack_damage_bonus(
        &self,
        stack: &ItemStack,
        attacker: mod_api::LivingRef,
        target: mod_api::EntityRef,
        base_damage: f32,
    ) -> Option<f32> {
        let (_, _, fall, flying) = self.item_combat_actor(attacker)?;
        if self.entity_level(attacker.entity())?.dimension() != self.dim.key()
            || self.entity_level(target)?.dimension() != self.dim.key()
        {
            return None;
        }
        self.native_entity_read_target(target)?;
        // `Enchantment.damageContext`: ORIGIN is the victim's position.
        let origin = self.entity_position(target);
        let target = self.entity_kind(target).map(|kind| kind.id(self))?;
        let actor = self
            .entity_kind(attacker.entity())
            .map(|kind| kind.id(self))?;
        let source = self.item_resource_damage_source(stack, attacker)?;
        let source = source.damage_type.to_string();
        let effective = self.item_combat_stack(stack);
        let ctx = horizon_items::enchant::EffectContext {
            this: Some(&target),
            attacker: Some(&actor),
            direct_attacker: Some(&actor),
            is_direct: true,
            damage_type: Some(&source),
            items: Some(world_items!(self)),
            direct_motion: Some((fall, flying)),
            origin,
            ..Default::default()
        };
        Some(stack_attack_bonus_preview(
            &world_stations!(self).enchantments,
            &effective,
            &ctx,
            &self.world.random,
            base_damage,
        ))
    }

    /// Motion `(fall_distance, is_flying)` of a target entity for enchantment requirements.
    fn enchantment_target_motion(&self, target: super::commands::Target) -> Option<(f64, bool)> {
        use super::commands::Target;
        match target {
            Target::Player => self
                .player
                .as_ref()
                .map(|p| (p.fall_distance, p.fall_flying || p.flying)),
            Target::Guest(conn) => self
                .command_guest(conn)
                .and_then(|g| g.motion.as_ref())
                .map(|p| (p.fall_distance, p.fall_flying || p.flying)),
            Target::Trident(id) => self
                .tridents
                .iter()
                .find(|t| t.id == id)
                .map(|t| (t.fall_distance, false)),
            Target::Mob(id) => self
                .mob_by_id(id)
                .map(|m| (m.fall_distance, m.extra.fall_flying)),
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|s| s.id == id)
                .map(|s| (s.enchantment_fall_distance, false)),
            Target::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.fall_distance, false)),
            _ => Some((0.0, false)),
        }
    }

    /// Copy of `target`'s own random stream (`victim.getRandom()`), without advancing it.
    fn damage_victim_random_copy(
        &self,
        target: super::commands::Target,
    ) -> horizon_core::random::EntityRandom {
        use super::commands::Target;
        let own = match target {
            Target::Player => self.player.as_ref().map(|p| p.random.clone()),
            Target::Guest(conn) => self
                .command_guest(conn)
                .and_then(|g| g.motion.as_ref().map(|p| p.random.clone())),
            Target::Mob(id) => self.mob_by_id(id).map(|m| m.random.clone()),
            Target::Dragon(id) => self
                .dragon
                .as_ref()
                .filter(|d| d.id == id)
                .map(|d| horizon_core::random::EntityRandom::own(d.random.clone())),
            Target::DragonPart(_) => self
                .dragon
                .as_ref()
                .map(|d| horizon_core::random::EntityRandom::own(d.random.clone())),
            Target::Boat(id) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map(|b| b.random.clone()),
            Target::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.random.clone()),
            Target::Item(id) => self
                .dropped
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.random.clone()),
            Target::Projectile(id) => self
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.random.0.clone()),
            Target::Trident(id) => self
                .tridents
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.random.clone()),
            _ => None,
        };
        own.unwrap_or_else(|| {
            horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::clone(
                &self.world.random,
            ))
        })
    }

    /// Resolve an optional source entity (`direct` or `causing`) for a level-local query.
    /// A stale handle counts as absent (`Ok(None)`); a live entity in another level refuses (`Err(())`).
    fn knockback_source_entity(
        &self,
        entity: Option<mod_api::EntityRef>,
    ) -> Result<Option<(mod_api::EntityRef, super::commands::Target)>, ()> {
        let Some(entity) = entity else {
            return Ok(None);
        };
        if self.held_out.contains(&entity.id())
            || self.native_lifecycle.epoch() != Some(entity.epoch())
        {
            return Ok(None);
        }
        if let Some(target) = self.native_entity_target(entity) {
            if self.target_level(target) != self.dim {
                return Err(());
            }
            return Ok(Some((entity, target)));
        }
        if matches!(
            self.server_resident_entity(entity.id()),
            horizon_client::join_seq::residency::table::EntityLookup::Found { location, .. }
                if location.owner.dimension != self.dim.key()
        ) {
            return Err(());
        }
        Ok(None)
    }

    /// Server-only `EnchantmentHelper.modifyKnockback` preview over cloned level and victim RNGs.
    pub(in crate::game) fn item_resource_modify_knockback(
        &self,
        stack: &ItemStack,
        victim: mod_api::EntityRef,
        damage_type: &str,
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
        base: f32,
    ) -> Option<f32> {
        if !self.is_logical_server() {
            return None;
        }
        self.items().get(&stack.item)?;
        self.health_resources.damage.id(damage_type)?;
        let victim_target = self.native_entity_target(victim)?;
        if self.target_level(victim_target) != self.dim {
            return None;
        }
        let direct = self.knockback_source_entity(direct).ok()?;
        let causing = self.knockback_source_entity(causing).ok()?;
        let causing = causing.or(direct);
        let is_direct = direct.map(|(e, _)| e) == causing.map(|(e, _)| e);
        let victim_kind = self.entity_kind(victim)?.id(self);
        let direct_kind = direct.and_then(|(e, _)| self.entity_kind(e).map(|k| k.id(self)));
        let causing_kind = causing.and_then(|(e, _)| self.entity_kind(e).map(|k| k.id(self)));
        let origin = self.target_position(victim_target);
        let place = origin.map(|origin| self.loot_place_at(origin, None));
        let this_motion = self.enchantment_target_motion(victim_target);
        let direct_motion = direct.and_then(|(_, t)| self.enchantment_target_motion(t));
        let attacker_motion = causing.and_then(|(_, t)| self.enchantment_target_motion(t));
        let effective = self.item_combat_stack(stack);
        let ctx = horizon_items::enchant::EffectContext {
            this: Some(&victim_kind),
            attacker: causing_kind.as_deref(),
            direct_attacker: direct_kind.as_deref(),
            is_direct,
            damage_type: Some(damage_type),
            this_motion,
            attacker_motion,
            direct_motion,
            items: Some(world_items!(self)),
            origin,
            place: place.as_ref(),
            ..Default::default()
        };
        let mut level_random = self.world.random.clone();
        let mut victim_random = self.damage_victim_random_copy(victim_target);
        Some(super::enchant_effects::stack_enchanted_knockback(
            &world_stations!(self).enchantments,
            &effective,
            &ctx,
            &mut level_random,
            &mut victim_random,
            base,
        ))
    }

    /// Whether enchantments `a` and `b` may share an item (`Enchantment.areCompatible`), by the
    /// world's enchantment definitions. API @API:item_components@.
    pub(in crate::game) fn enchantments_compatible(&self, a: &str, b: &str) -> bool {
        world_stations!(self).enchantments.compatible(a, b)
    }
    /// Roll through the game's enchantment registry and the active level's random source.
    pub(in crate::game) fn item_resource_enchant_randomly(
        &mut self,
        stack: &ItemStack,
        level: mod_api::LevelRef,
        power: i32,
        pool: &mod_api::Identifier,
    ) -> Result<Option<ItemStack>, mod_api::StackWriteError> {
        if level.dimension() != self.dim.key() || self.native_level_world(level).is_none() {
            return Ok(None);
        }
        let items = world_items!(self);
        let enchantments = &world_stations!(self).enchantments;
        let pool = enchantments.tag(&pool.to_string());
        if pool.is_empty() {
            return Ok(None);
        }
        let value = enchantments.enchantable_of(stack);
        let picked = enchantments.select_with_value(
            items,
            &mut self.world.random,
            &stack.item,
            power,
            pool,
            value,
        );
        Ok(horizon_client::stations::apply_enchantment_list(
            stack, picked,
        ))
    }
    /// Wear a detached stack through the game's own durability logic (`ItemStack.hurtAndBreak`).
    pub(in crate::game) fn item_stack_hurt_and_break(
        &mut self,
        stack: &ItemStack,
        level: mod_api::LevelRef,
        amount: i32,
        player: Option<mod_api::PlayerRef>,
    ) -> Result<Option<ItemStack>, mod_api::StackWriteError> {
        if !self.level_in_place(level) {
            return Err(mod_api::StackWriteError::Unavailable);
        }
        let Some(player) = player else {
            let (updated, _) =
                self.damage_stack_worn(stack, amount, super::durability::Wearer::Nobody);
            return Ok(updated);
        };
        let conn = match self.player_handle_read(player) {
            Some(super::native_server::PlayerRead::Acting { .. }) => None,
            Some(super::native_server::PlayerRead::Guest(guest))
                if guest.dimension == self.dim.id() =>
            {
                Some(guest.conn)
            }
            _ => return Err(mod_api::StackWriteError::Unavailable),
        };
        let (updated, _) = match conn {
            None => self.damage_stack_worn(stack, amount, super::durability::Wearer::Player),
            Some(conn) => self
                .as_guest(conn, |game| {
                    game.damage_stack_worn(stack, amount, super::durability::Wearer::Player)
                })
                .ok_or(mod_api::StackWriteError::Unavailable)?,
        };
        Ok(updated)
    }
    /// Whether an enchantment on `stack` has effect component `effect`, by the world's
    /// enchantment definitions (`EnchantmentHelper.has`), behind
    /// `ItemResource::has_enchantment_effect`, through the opaque backend. API
    /// @API:item_components@.
    pub(super) fn item_has_enchantment_effect(&self, stack: &ItemStack, effect: &str) -> bool {
        world_stations!(self)
            .enchantments
            .has_component(stack, effect)
    }
    /// `EnchantmentHelper.modifyDurabilityToRepairFromXp`, behind
    /// `ItemResource::durability_to_repair_from_xp`, through the opaque backend. API
    /// @API:item_components@.
    pub(super) fn item_durability_to_repair_from_xp(
        &mut self,
        stack: &ItemStack,
        points: u32,
    ) -> u32 {
        super::enchant_effects::repair_from_xp(
            &world_stations!(self).enchantments,
            Some(world_items!(self)),
            stack,
            points,
            &mut self.world.random,
        )
    }
}

// Native mods use these helpers.
#[allow(dead_code)]
impl Game<'_> {
    /// Read a native component, including the item's default when not patched.
    pub(super) fn native_component<'a>(
        &'a self,
        stack: &'a ItemStack,
        id: &str,
    ) -> Result<Option<&'a Tag>, NativeComponentError> {
        if horizon_protocol::item::custom::id(id).is_none() {
            return Err(NativeComponentError::UnknownType);
        }
        if let Some(data) = stack.data() {
            if data.other(&format!("!{id}")).is_some() {
                return Ok(None);
            }
            if let Some(value) = data.other(id) {
                return Ok(Some(value));
            }
        }
        Ok(self
            .items()
            .get(&stack.item)
            .and_then(|item| item.custom_components.get(id)))
    }

    /// Set a registered native component after checking the network NBT limits.
    pub(super) fn native_set_component(
        &self,
        stack: &mut ItemStack,
        id: &str,
        value: Tag,
    ) -> Result<(), NativeComponentError> {
        if horizon_protocol::item::custom::id(id).is_none() {
            return Err(NativeComponentError::UnknownType);
        }
        horizon_core::nbt::validate_component_value(&value).map_err(|error| {
            NativeComponentError::InvalidValue(horizon_protocol::Error::new(error))
        })?;
        let default = self
            .items()
            .get(&stack.item)
            .and_then(|item| item.custom_components.get(id));
        let value = (default != Some(&value)).then_some(value);
        let removed = format!("!{id}");
        let data = stack.data_mut();
        data.set_other(&removed, None);
        data.set_other(id, value);
        stack.tidy();
        Ok(())
    }

    /// Remove a native component, including its item default.
    pub(super) fn native_remove_component(
        &self,
        stack: &mut ItemStack,
        id: &str,
    ) -> Result<(), NativeComponentError> {
        if horizon_protocol::item::custom::id(id).is_none() {
            return Err(NativeComponentError::UnknownType);
        }
        let default = self
            .items()
            .get(&stack.item)
            .is_some_and(|item| item.custom_components.contains_key(id));
        let removed = format!("!{id}");
        let data = stack.data_mut();
        data.set_other(id, None);
        data.set_other(&removed, default.then(|| Tag::Compound(Default::default())));
        stack.tidy();
        Ok(())
    }
}

#[cfg(test)]
mod equippable_slot_tests {
    use horizon_client::items::ItemStack;

    /// `Equippable.slot`: armour goes where it is worn, a plain item goes nowhere.
    #[test]
    #[ignore = "daily"]
    fn the_equippable_slot_follows_the_equippable_component() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let slot = |item: &str| game.item_equippable_slot(&ItemStack::new(item, 1));
            assert_eq!(slot("minecraft:iron_helmet").as_deref(), Some("head"));
            assert_eq!(slot("minecraft:iron_boots").as_deref(), Some("feet"));
            assert_eq!(slot("minecraft:dirt"), None);
        });
    }
}

#[cfg(test)]
mod enchantment_conflict_tests {
    use super::ItemStack;
    use crate::game::api_values::{stack_value, test_snapshot};
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_core::random::RandomSource;
    use mod_api::{Identifier, ItemResource, LevelRef, WorldEpoch};

    #[test]
    #[ignore = "daily"]
    fn enchanting_a_resource_uses_the_active_levels_random_and_preserves_the_input() {
        with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            let stack = ItemStack::new("minecraft:book", 1);
            let resource = ItemResource::of(&test_snapshot(&stack));
            let pool = Identifier::parse("minecraft:in_enchanting_table").unwrap();
            let missing = Identifier::parse("fixture:missing").unwrap();
            let mut expected_random = game.world.random.clone();

            assert!(
                resource
                    .enchant_randomly(game, stale, 30, &pool)
                    .unwrap()
                    .is_none()
            );
            assert!(
                resource
                    .enchant_randomly(game, level, 30, &missing)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                game.world.random.clone().next_long(),
                expected_random.clone().next_long()
            );

            // Vanilla still rolls enchantments and advances the RNG at zero power.
            let power = 0;
            let definitions = &game.stations().enchantments;
            let expected = definitions.select(
                game.items(),
                &mut expected_random,
                &stack,
                power,
                definitions.tag("minecraft:in_enchanting_table"),
            );
            assert!(!expected.is_empty());
            let result = resource
                .enchant_randomly(game, level, power, &pool)
                .unwrap()
                .unwrap();
            let result = stack_value(result.as_stack()).unwrap();
            assert_eq!(&*result.item, "minecraft:enchanted_book");
            assert_eq!(result.stored_enchantments().len(), expected.len());
            for (id, level) in expected {
                assert!(result.stored_enchantments().contains(&(id, level)));
            }
            assert!(
                stack_value(resource.as_stack())
                    .unwrap()
                    .all_enchantments()
                    .is_empty()
            );
            assert_eq!(game.world.random.next_long(), expected_random.next_long());
        });
    }

    /// `Enchantment.areCompatible`: the same enchantment twice and the exclusive sets conflict,
    /// others and unknown ids do not.
    #[test]
    #[ignore = "daily"]
    fn enchantments_compatible_follows_the_exclusive_sets() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            assert!(!game.enchantments_compatible("minecraft:sharpness", "minecraft:smite"));
            assert!(!game.enchantments_compatible("minecraft:sharpness", "minecraft:sharpness"));
            assert!(game.enchantments_compatible("minecraft:sharpness", "minecraft:unbreaking"));
            assert!(game.enchantments_compatible("minecraft:sharpness", "mod:unknown"));
        });
    }

    /// `EnchantmentHelper.modifyDurabilityToRepairFromXp`: runs the stack's `repair_with_xp`
    /// effects over the experience points, returning points unchanged when no effect applies.
    #[test]
    #[ignore = "daily"]
    fn durability_to_repair_from_xp_runs_the_stacks_repair_with_xp_effects() {
        with_game(|game| {
            let mut expected_random = game.world.random.clone();

            let mut mending = ItemStack::new("minecraft:diamond_pickaxe", 1);
            mending.enchant("minecraft:mending", 1);
            let mending = ItemResource::of(&test_snapshot(&mending));
            assert_eq!(mending.durability_to_repair_from_xp(game, 7), 14);
            assert_eq!(mending.durability_to_repair_from_xp(game, 0), 0);

            let mut unbreaking = ItemStack::new("minecraft:diamond_pickaxe", 1);
            unbreaking.enchant("minecraft:unbreaking", 3);
            let unbreaking = ItemResource::of(&test_snapshot(&unbreaking));
            assert_eq!(unbreaking.durability_to_repair_from_xp(game, 7), 7);

            assert_eq!(game.world.random.next_long(), expected_random.next_long());
        });
    }
}

#[cfg(test)]
mod item_resource_property_tests {
    fn engine(resource: &mod_api::ItemResource, count: u32) -> horizon_items::items::ItemStack {
        super::super::api_values::stack_value(&resource.to_stack(count).unwrap()).unwrap()
    }
    use serde_json::Value;
    mod support {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixture_support/item_resource_properties.rs"
        ));
    }
    /// All seven reads and their game consumers, with independently recorded vanilla outcomes.
    #[test]
    #[ignore = "daily"]
    fn effective_resource_properties_match_vanilla() {
        let inputs = std::env::var("HORIZON_ITEM_PROPERTIES_CASES")
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|_| {
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/item_resource_properties.jsonl"
                ))
                .into()
            });
        let expected = std::env::var("HORIZON_ITEM_PROPERTIES_EXPECTED")
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|_| {
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/item_resource_properties_expected.jsonl"
                ))
                .into()
            });
        let rows = |text: &str| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let (inputs, expected) = (rows(&inputs), rows(&expected));
        assert!(inputs.len() >= 41);
        assert_eq!(inputs.len(), expected.len());
        crate::game::native_entity_refs::tests::with_game(|game| {
            // Authoritative tag reads are available only while a world is owned.
            game.session_lock =
                Some(horizon_client::save::SessionLock::acquire(&game.save.root).unwrap());
            for (input, expected) in inputs.iter().zip(&expected) {
                assert_eq!(input["name"], expected["name"]);
                let support::Outcome {
                    item,
                    material,
                    values,
                } = support::evaluate(game, input);
                assert_eq!(&values, expected, "{}", input["name"]);
                let stack = engine(&item, 1);
                let definitions = &game.items().enchantments;
                let props = definitions.props(&stack.item);
                assert_eq!(
                    game.use_duration(&stack),
                    expected["use_duration"].as_i64().unwrap() as i32
                );
                assert_eq!(
                    horizon_client::stations::is_damageable(game.items(), &stack),
                    item.damageable(game)
                );
                assert_eq!(
                    stack.has_foil(props.and_then(|value| value.glint)),
                    item.foil(game)
                );
                assert_eq!(
                    horizon_client::item_tooltip::rarity(
                        &stack,
                        props.map_or("common", |value| value.rarity.as_str())
                    ),
                    item.rarity(game).as_str()
                );
                assert_eq!(
                    horizon_client::stations::is_valid_repair_item(
                        definitions,
                        game.items(),
                        &stack,
                        &engine(&material, 1)
                    ),
                    item.repairable(game, &material)
                );
            }
            game.session_lock = None;
        });
    }
    /// Changed defaults and a patched mod consumable exercise the real game consumers.
    #[test]
    #[ignore = "daily"]
    fn item_resource_changed_defaults_and_consumption() {
        use horizon_client::items::ItemStack;
        use mod_api::{ComponentId, ItemResource, Tag};
        use serde_json::json;
        use std::{fs, path::Path};
        fn link_fixture_source(source: &Path, target: &Path) {
            #[cfg(unix)]
            std::os::unix::fs::symlink(source, target).unwrap();
            #[cfg(not(unix))]
            {
                // Windows file hard links need no symlink privilege. Copy across volumes.
                if source.is_dir() {
                    fs::create_dir(target).unwrap();
                    for entry in fs::read_dir(source).unwrap() {
                        let entry = entry.unwrap();
                        link_fixture_source(&entry.path(), &target.join(entry.file_name()));
                    }
                } else if fs::hard_link(source, target).is_err() {
                    fs::copy(source, target).unwrap();
                }
            }
        }
        let resources = std::path::PathBuf::from(std::env::var("HORIZON_TEST_RESOURCES").unwrap());
        // A private default report goes through the owning resource load and all its metadata
        // readers, exactly as a registration-time change does. Shared resources stay read-only.
        let root =
            std::env::temp_dir().join(format!("horizon-property-defaults-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for entry in fs::read_dir(&resources).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != "items.json" && entry.file_name() != "command-registries.json" {
                link_fixture_source(&entry.path(), &root.join(entry.file_name()));
            }
        }
        let mut defaults: Value =
            serde_json::from_slice(&fs::read(resources.join("items.json")).unwrap()).unwrap();
        defaults["minecraft:iron_sword"]["minecraft:damage"] = json!(75);
        defaults["minecraft:iron_sword"]["minecraft:enchantment_glint_override"] = json!(false);
        defaults["horizon:consumable_fixture"] = defaults["minecraft:stick"].clone();
        // A mod item belongs to the registry as well as the component report.
        let mut registries: Value =
            serde_json::from_slice(&fs::read(resources.join("command-registries.json")).unwrap())
                .unwrap();
        registries["items"]
            .as_array_mut()
            .unwrap()
            .push(json!("horizon:consumable_fixture"));
        fs::write(
            root.join("command-registries.json"),
            serde_json::to_vec(&registries).unwrap(),
        )
        .unwrap();
        defaults["minecraft:wooden_sword"]["minecraft:repairable"] = json!({"items":"#planks"});
        fs::write(
            root.join("items.json"),
            serde_json::to_vec(&defaults).unwrap(),
        )
        .unwrap();
        crate::game::native_entity_refs::tests::with_game_at(root.clone(), |game| {
            game.session_lock =
                Some(horizon_client::save::SessionLock::acquire(&game.save.root).unwrap());
            let wood = ItemResource::of(&super::super::api_values::test_snapshot(&ItemStack::new(
                "minecraft:wooden_sword",
                1,
            )));
            let plank = ItemResource::of(&super::super::api_values::test_snapshot(
                &ItemStack::new("minecraft:oak_planks", 1),
            ));
            assert!(wood.repairable(game, &plank));
            assert!(horizon_client::stations::is_valid_repair_item(
                &game.items().enchantments,
                game.items(),
                &engine(&wood, 1),
                &engine(&plank, 1)
            ));
            assert!(!horizon_items::enchant::Enchantments::item_in(
                game.items(),
                &["#planks".into()],
                "minecraft:iron_ingot"
            ));
            let stack = ItemStack::new("minecraft:iron_sword", 1);
            let resource = ItemResource::of(&super::super::api_values::test_snapshot(&stack));
            let bar = resource.bar(game).unwrap();
            // The independent oracle records the equivalent effective damage as a stack patch.
            let expected: Value = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/item_resource_properties_expected.jsonl"
            ))
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|row| row["name"] == "prototype-damage-equivalent")
            .unwrap();
            assert_eq!(
                serde_json::json!({"width":bar.width,"color":bar.color}),
                expected["bar"]
            );
            let info = game.items().get(&stack.item);
            assert_eq!(stack.effective_damage(info), 75);
            assert_eq!(
                horizon_client::hud_overlays::damage_bar(
                    stack.effective_damage(info),
                    stack.max_damage(info)
                ),
                Some((bar.width, bar.color))
            );
            let damage = ComponentId::new("minecraft:damage").unwrap();
            let zero = resource.with_component(game, &damage, Tag::Int(0)).unwrap();
            assert_eq!(zero.component(&damage), Some(Tag::Int(0)));
            assert_eq!(engine(&zero, 1).effective_damage(info), 0);
            assert!(zero.bar(game).is_none());
            let removed = resource.without_component(game, &damage);
            assert_eq!(engine(&removed, 1).effective_damage(info), 0);
            assert!(removed.bar(game).is_none());
            let enchanted = resource
                .with_component(
                    game,
                    &ComponentId::new("minecraft:enchantments").unwrap(),
                    Tag::compound([("minecraft:sharpness", Tag::Int(1))]),
                )
                .unwrap();
            let glint = game
                .items()
                .enchantments
                .props(&stack.item)
                .and_then(|p| p.glint);
            assert_eq!(glint, Some(false));
            assert!(!enchanted.foil(game));
            assert!(!engine(&enchanted, 1).has_foil(glint));
            let inherited = enchanted.without_component(
                game,
                &ComponentId::new("minecraft:enchantment_glint_override").unwrap(),
            );
            assert!(inherited.foil(game));
            assert!(engine(&inherited, 1).has_foil(glint));

            let base = ItemResource::of(&super::super::api_values::test_snapshot(&ItemStack::new(
                "horizon:consumable_fixture",
                2,
            )));
            let consumable = ComponentId::new("minecraft:consumable").unwrap();
            let patched = base
                .with_component(
                    game,
                    &consumable,
                    Tag::compound([
                        ("consume_seconds", Tag::Float(0.1_f32.to_bits())),
                        ("has_consume_particles", Tag::Byte(0)),
                    ]),
                )
                .unwrap();
            let stack = engine(&patched, 2);
            let info = game.items().get(&stack.item).unwrap().clone();
            assert_eq!(game.use_duration(&stack), 2);
            assert!(!game.mod_use(&stack));
            assert!(
                engine(&patched.without_component(game, &consumable), 1)
                    .consumable(Some(&info))
                    .is_none()
            );
            game.creative = false;
            game.right = true;
            game.screen = crate::game::Screen::Playing;
            game.inventory[game.selected] = Some(stack);
            assert!(game.start_eating(&info));
            assert!(game.using.is_some());
            game.tick_using();
            assert_eq!(game.held().unwrap().count, 2);
            game.tick_using();
            assert!(game.using.is_none());
            assert_eq!(
                game.held().unwrap().count,
                1,
                "completion must consume the patched mod item"
            );
            game.session_lock = None;
        });
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod hot_key_tests {
    #[test]
    #[ignore = "daily"]
    fn resolved_keys_select_fuel_and_compost_metadata() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                let key = |name| mod_api::__private::item_key(name).unwrap();
                assert_eq!(game.item_burn_time(key("minecraft:coal")), Some(1600));
                assert_eq!(game.item_burn_time(key("minecraft:stone")), None);
                assert_eq!(game.item_compost_chance(key("minecraft:wheat")), Some(0.65));
                assert_eq!(game.item_compost_chance(key("minecraft:stone")), None);
            });
        });
    }
}

#[cfg(test)]
mod combat_query_tests {
    use super::super::api_values::test_snapshot;
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::{Aabb, Vec3};
    use horizon_core::random::RandomSource;

    fn actor(game: &mut Game<'_>) -> mod_api::LivingRef {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
        mod_api::LivingRef::new(game.entity(20).unwrap())
    }
    fn resource(stack: &ItemStack) -> mod_api::ItemResource {
        mod_api::ItemResource::of(&test_snapshot(stack))
    }
    fn patch(stack: &mut ItemStack, id: &str, value: serde_json::Value) {
        stack
            .data_mut()
            .set_other(id, Some(horizon_client::scoreboard::json_to_tag(&value)));
    }

    #[test]
    fn stack_combat_random_preview_repeats_without_consuming_attack_rng() {
        use horizon_core::random::LegacyRandom;
        use horizon_items::enchant::{EffectContext, Enchantments};
        let definition = serde_json::json!({
            "max_level": 1,
            "effects": {"minecraft:damage": [{
                "requirements": {"condition": "minecraft:random_chance", "chance": 0.5},
                "effect": {"type": "minecraft:add", "value": 5.0}
            }]}
        });
        let enchantments = Enchantments::default()
            .with_entries([("test:random_damage", &definition)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.enchant("test:random_damage", 1);
        for (seed, expected) in [(0, 0.0), (4096, 5.0)] {
            let mut live = LegacyRandom::new(seed);
            let ctx = EffectContext::default();
            for _ in 0..3 {
                assert_eq!(
                    stack_attack_bonus_preview(&enchantments, &stack, &ctx, &live, 7.0),
                    expected
                );
            }
            // The actual attack still sees the first random draw after all previews.
            assert_eq!(
                super::super::enchant_effects::stack_enchanted_damage(
                    &enchantments,
                    &stack,
                    &ctx,
                    &mut live,
                    7.0
                ) - 7.0,
                expected
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn stack_combat_queries_match_attacks_and_preserve_equipment_and_rng() {
        with_game(|game| {
            let attacker = actor(game);
            let target = attacker.entity();
            let sword = ItemStack::new("minecraft:diamond_sword", 1);
            game.inventory[game.selected] = Some(sword.clone());
            let plain = resource(&sword);
            assert_eq!(
                plain.attack_damage_bonus(game, attacker, target, 7.0),
                Some(0.0)
            );
            assert_eq!(
                plain
                    .damage_source(game, attacker)
                    .unwrap()
                    .damage_type
                    .to_string(),
                "minecraft:player_attack"
            );
            let range = plain.entity_attack_range(game, attacker).unwrap();
            assert_eq!((range.min, range.max, range.hitbox_margin), (0.0, 3.0, 0.0));
            let mut weapon = sword.clone();
            weapon.enchant("minecraft:sharpness", 3);
            let enchanted = resource(&weapon);
            let mut random = game.world.random.clone();
            assert_eq!(
                enchanted.attack_damage_bonus(game, attacker, target, 7.0),
                Some(2.0)
            );
            assert_eq!(game.world.random.next_float(), random.next_float());
            assert_eq!(
                game.held().unwrap().enchantments().len(),
                0,
                "query did not equip the weapon"
            );
            game.inventory[game.selected] = Some(weapon.clone());
            assert_eq!(
                enchanted
                    .attack_damage_bonus(game, attacker, target, 7.0)
                    .unwrap(),
                game.enchanted_damage("minecraft:player", 7.0, Some(target.id())) - 7.0
            );
            patch(
                &mut weapon,
                "!minecraft:enchantments",
                serde_json::json!({}),
            );
            // Explicit removal is tested on a stack without a simultaneous positive override.
            weapon.data_mut().enchantments.clear();
            assert_eq!(
                resource(&weapon).attack_damage_bonus(game, attacker, target, 7.0),
                Some(0.0)
            );

            let mut spear = ItemStack::new("minecraft:wooden_spear", 1);
            patch(
                &mut spear,
                "minecraft:attack_range",
                serde_json::json!({"min_reach": 2.0, "max_reach": 4.5, "hitbox_margin": 0.125}),
            );
            let range = resource(&spear)
                .entity_attack_range(game, attacker)
                .unwrap();
            assert_eq!(
                (range.min, range.max, range.hitbox_margin),
                (2.0, 4.5, 0.125)
            );
            game.inventory[game.selected] = Some(spear.clone());
            let eye = game.eye_position().unwrap();
            for distance in [1.875, 4.625, 7.625, 7.626] {
                let box_ = Aabb::new(
                    Vec3::new(eye[0] - 0.3, eye[1] - 1.0, eye[2] + distance),
                    Vec3::new(eye[0] + 0.3, eye[1] + 1.0, eye[2] + distance + 0.6),
                );
                assert_eq!(
                    game.within_attack_range(&box_),
                    range.contains(distance, 3.0)
                );
            }
            spear.data_mut().set_other("minecraft:attack_range", None);
            patch(&mut spear, "!minecraft:attack_range", serde_json::json!({}));
            assert_eq!(
                resource(&spear)
                    .entity_attack_range(game, attacker)
                    .unwrap(),
                plain.entity_attack_range(game, attacker).unwrap()
            );

            let mut mace = ItemStack::new("minecraft:mace", 1);
            mace.enchant("minecraft:density", 2);
            game.player.as_mut().unwrap().fall_distance = 4.0;
            let preview = resource(&mace);
            assert_eq!(
                preview
                    .damage_source(game, attacker)
                    .unwrap()
                    .damage_type
                    .to_string(),
                "minecraft:mace_smash"
            );
            assert_eq!(
                preview.attack_damage_bonus(game, attacker, target, 6.0),
                Some(18.0)
            );
            game.inventory[game.selected] = Some(mace.clone());
            assert_eq!(game.smash_damage_bonus("minecraft:player", None), 18.0);
            patch(
                &mut mace,
                "minecraft:damage_type",
                serde_json::json!("minecraft:magic"),
            );
            let overridden = resource(&mace).damage_source(game, attacker).unwrap();
            assert_eq!(overridden.damage_type.to_string(), "minecraft:magic");
            assert_eq!(overridden.direct, Some(target));
            assert_eq!(overridden.causing, Some(target));
            game.inventory[game.selected] = Some(mace);
            assert_eq!(
                super::super::creatures::source_damage_type(game.attack_source([0.0; 3])),
                "minecraft:magic"
            );

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(horizon_client::mobs::Mob::new(21, kind, Vec3::ZERO, 0.0));
            let zombie = mod_api::LivingRef::new(game.entity(21).unwrap());
            assert_eq!(
                plain
                    .damage_source(game, zombie)
                    .unwrap()
                    .damage_type
                    .to_string(),
                "minecraft:mob_attack"
            );
            assert_eq!(plain.entity_attack_range(game, zombie).unwrap().max, 3.0);
            let mob_spear = resource(&ItemStack::new("minecraft:wooden_spear", 1))
                .entity_attack_range(game, zombie)
                .unwrap();
            assert_eq!(
                (mob_spear.min, mob_spear.max, mob_spear.hitbox_margin),
                (1.0, 2.25, 0.125)
            );
            assert_eq!(
                enchanted.attack_damage_bonus(game, zombie, target, 7.0),
                Some(2.0)
            );
            let stale =
                mod_api::LivingRef::new(mod_api::EntityRef::new(mod_api::WorldEpoch::new(999), 20));
            assert!(plain.entity_attack_range(game, stale).is_none());
            assert!(plain.damage_source(game, stale).is_none());
            assert!(
                plain
                    .attack_damage_bonus(game, stale, target, 1.0)
                    .is_none()
            );
            assert!(
                plain
                    .attack_damage_bonus(game, attacker, stale.entity(), 1.0)
                    .is_none()
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn stack_combat_immunity_honors_default_override_tag_and_removal() {
        with_game(|game| {
            let attacker = actor(game);
            let mut stack = ItemStack::new("minecraft:netherite_chestplate", 1);
            let mut source = resource(&stack).damage_source(game, attacker).unwrap();
            source.damage_type = mod_api::Identifier::parse("minecraft:lava").unwrap();
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(false));
            assert_eq!(
                game.stack_can_be_hurt_by(&stack, "minecraft:lava"),
                Some(false)
            );
            source.damage_type = mod_api::Identifier::parse("minecraft:cactus").unwrap();
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(true));
            patch(
                &mut stack,
                "minecraft:damage_resistant",
                serde_json::json!({"types": ["minecraft:cactus"]}),
            );
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(false));
            assert_eq!(
                game.stack_can_be_hurt_by(&stack, "minecraft:cactus"),
                Some(false)
            );
            source.damage_type = mod_api::Identifier::parse("minecraft:lava").unwrap();
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(true));
            patch(
                &mut stack,
                "minecraft:damage_resistant",
                serde_json::json!({"types": "#minecraft:is_fire"}),
            );
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(false));
            stack
                .data_mut()
                .set_other("minecraft:damage_resistant", None);
            patch(
                &mut stack,
                "!minecraft:damage_resistant",
                serde_json::json!({}),
            );
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), Some(true));
            source.damage_type = mod_api::Identifier::parse("test:unknown").unwrap();
            assert_eq!(resource(&stack).can_be_hurt_by(game, &source), None);
        });
    }
    #[test]
    #[ignore = "daily"]
    fn stack_combat_prototype_overrides_and_removals_match_attacks() {
        with_game(|game| {
            let attacker = actor(game);
            let target = attacker.entity();
            let prototypes = std::sync::Arc::make_mut(
                &mut std::sync::Arc::get_mut(&mut game.pack.item_renderer)
                    .expect("fixture owns its renderer")
                    .models
                    .prototypes,
            );
            let prototype = prototypes
                .get_mut("minecraft:diamond_sword")
                .unwrap()
                .as_object_mut()
                .unwrap();
            prototype.insert(
                "minecraft:enchantments".into(),
                serde_json::json!({"minecraft:sharpness": 3}),
            );
            prototype.insert(
                "minecraft:damage_type".into(),
                serde_json::json!("minecraft:magic"),
            );
            let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
            let defaults = resource(&sword);
            assert_eq!(
                defaults.attack_damage_bonus(game, attacker, target, 7.0),
                Some(2.0)
            );
            assert_eq!(
                defaults
                    .damage_source(game, attacker)
                    .unwrap()
                    .damage_type
                    .to_string(),
                "minecraft:magic"
            );
            game.inventory[game.selected] = Some(sword.clone());
            assert_eq!(
                game.enchanted_damage("minecraft:player", 7.0, Some(target.id())),
                9.0
            );
            assert_eq!(
                super::super::creatures::source_damage_type(game.attack_source([0.0; 3])),
                "minecraft:magic"
            );
            patch(&mut sword, "!minecraft:enchantments", serde_json::json!({}));
            patch(&mut sword, "!minecraft:damage_type", serde_json::json!({}));
            let removed = resource(&sword);
            assert_eq!(
                removed.attack_damage_bonus(game, attacker, target, 7.0),
                Some(0.0)
            );
            assert_eq!(
                removed
                    .damage_source(game, attacker)
                    .unwrap()
                    .damage_type
                    .to_string(),
                "minecraft:player_attack"
            );
            game.inventory[game.selected] = Some(sword);
            assert_eq!(
                game.enchanted_damage("minecraft:player", 7.0, Some(target.id())),
                7.0
            );
            assert_eq!(
                super::super::creatures::source_damage_type(game.attack_source([0.0; 3])),
                "minecraft:player_attack"
            );
        });
    }

    #[test]
    fn stack_knockback_preview_uses_both_cloned_streams_and_source_and_motion_predicates() {
        use horizon_core::random::{EntityRandom, LegacyRandom, LevelRandom};
        use horizon_items::enchant::{EffectContext, Enchantments};
        let definition = serde_json::json!({
            "max_level": 1,
            "effects": {"minecraft:knockback": [{
                "requirements": {
                    "condition": "minecraft:all_of",
                    "terms": [
                        {"condition": "minecraft:random_chance", "chance": 0.5},
                        {
                            "condition": "minecraft:damage_source_properties",
                            "predicate": {
                                "is_direct": false,
                                "direct_entity": {"type": "minecraft:arrow"},
                                "source_entity": {
                                    "type": "minecraft:player",
                                    "minecraft:movement": {"fall_distance": {"min": 2.0}}
                                }
                            }
                        },
                        {
                            "condition": "minecraft:entity_properties",
                            "entity": "this",
                            "predicate": {
                                "type": "minecraft:zombie",
                                "minecraft:movement": {"fall_distance": {"min": 1.0}}
                            }
                        }
                    ]
                },
                "effect": {"type": "minecraft:remove_binomial", "chance": 0.5}
            }]}
        });
        let enchantments = Enchantments::default()
            .with_entries([("test:dual_stream_kb", &definition)])
            .unwrap()
            .unwrap();
        let mut stack = ItemStack::new("minecraft:bow", 1);
        stack.enchant("test:dual_stream_kb", 1);
        let matching = EffectContext {
            this: Some("minecraft:zombie"),
            attacker: Some("minecraft:player"),
            direct_attacker: Some("minecraft:arrow"),
            is_direct: false,
            this_motion: Some((1.5, false)),
            attacker_motion: Some((2.5, false)),
            direct_motion: Some((0.0, false)),
            ..Default::default()
        };
        for seed in 0..16_i64 {
            let level_live = LevelRandom::for_level(LegacyRandom::new(seed));
            let victim_live = EntityRandom::own(LegacyRandom::new(seed.wrapping_add(999)));
            // Independent expected value: level stream gates requirement, victim stream runs remove_binomial.
            let mut expected_level = level_live.clone();
            let mut expected_victim = victim_live.clone();
            let expected = if expected_level.next_float() < 0.5 {
                let mut removed = 0;
                for _ in 0..4 {
                    if expected_victim.next_float() < 0.5 {
                        removed += 1;
                    }
                }
                4.0 - removed as f32
            } else {
                4.0
            };
            let first = super::super::enchant_effects::stack_enchanted_knockback(
                &enchantments,
                &stack,
                &matching,
                &mut level_live.clone(),
                &mut victim_live.clone(),
                4.0,
            );
            let repeat = super::super::enchant_effects::stack_enchanted_knockback(
                &enchantments,
                &stack,
                &matching,
                &mut level_live.clone(),
                &mut victim_live.clone(),
                4.0,
            );
            assert_eq!(first, expected);
            assert_eq!(repeat, first);
        }
        // Each failing predicate side leaves base unchanged.
        for mismatched in [
            EffectContext {
                is_direct: true,
                ..matching
            },
            EffectContext {
                direct_attacker: Some("minecraft:player"),
                ..matching
            },
            EffectContext {
                attacker: Some("minecraft:skeleton"),
                ..matching
            },
            EffectContext {
                attacker_motion: Some((1.0, false)),
                ..matching
            },
            EffectContext {
                this_motion: Some((0.5, false)),
                ..matching
            },
        ] {
            let mut l = LevelRandom::for_level(LegacyRandom::new(4096));
            let mut v = EntityRandom::own(LegacyRandom::new(7));
            assert_eq!(
                super::super::enchant_effects::stack_enchanted_knockback(
                    &enchantments,
                    &stack,
                    &mismatched,
                    &mut l,
                    &mut v,
                    4.0,
                ),
                4.0
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn modify_knockback_matches_real_hit_preserves_rng_and_refuses_invalid_handles() {
        use horizon_core::random::{EntityRandom, LegacyRandom};
        with_game(|game| {
            let attacker = actor(game);
            let player = attacker.entity();
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = horizon_client::mobs::Mob::new(21, kind, Vec3::ZERO, 0.0);
            mob.random = EntityRandom::own(LegacyRandom::new(2026));
            game.mobs.push(mob);
            let zombie = game.entity(21).unwrap();

            let plain = ItemStack::new("minecraft:diamond_sword", 1);
            game.inventory[game.selected] = Some(plain.clone());
            let mut kb_sword = plain.clone();
            kb_sword.enchant("minecraft:knockback", 2);
            let kb_res = resource(&kb_sword);

            let mut world_before = game.world.random.clone();
            let mut victim_before = game.mobs[0].random.clone();
            // Preview against zombie with Knockback II: base 1.5 -> 3.5; causing falls back to direct.
            let preview = kb_res
                .modify_knockback(
                    game,
                    zombie,
                    "minecraft:player_attack",
                    Some(player),
                    None,
                    1.5,
                )
                .expect("knockback preview");
            assert_eq!(preview, 3.5);
            // Neither live RNG stream advanced, and the queried stack was not equipped.
            assert_eq!(game.world.random.next_float(), world_before.next_float());
            assert_eq!(game.mobs[0].random.next_float(), victim_before.next_float());
            assert_eq!(game.held().unwrap().enchantments().len(), 0);

            // Real hit path with the same Knockback II sword matches the preview (base 0.0 -> 2.0; extra_knockback halves it).
            game.inventory[game.selected] = Some(kb_sword.clone());
            let (real_extra, _) = game.extra_knockback("minecraft:zombie", Some([0.0; 3]), 1.0);
            let preview_zero = kb_res
                .modify_knockback(
                    game,
                    zombie,
                    "minecraft:player_attack",
                    Some(player),
                    Some(player),
                    0.0,
                )
                .unwrap();
            assert_eq!(preview_zero * 0.5, real_extra);

            // Stale direct/causing handles count as absent (is_direct = true when both absent).
            let stale = mod_api::EntityRef::new(mod_api::WorldEpoch::new(999), 20);
            assert_eq!(
                kb_res.modify_knockback(
                    game,
                    zombie,
                    "minecraft:player_attack",
                    Some(stale),
                    Some(stale),
                    1.0
                ),
                Some(3.0)
            );
            // Component removal (!minecraft:enchantments) strips the enchantment from the effective stack.
            let mut stripped = kb_sword.clone();
            patch(
                &mut stripped,
                "!minecraft:enchantments",
                serde_json::json!({}),
            );
            stripped.data_mut().enchantments.clear();
            assert_eq!(
                resource(&stripped).modify_knockback(
                    game,
                    zombie,
                    "minecraft:player_attack",
                    Some(player),
                    None,
                    1.0,
                ),
                Some(1.0)
            );

            // Stale victim and unregistered damage type are refused.
            assert_eq!(
                kb_res.modify_knockback(
                    game,
                    stale,
                    "minecraft:player_attack",
                    Some(player),
                    None,
                    1.0
                ),
                None
            );
            assert_eq!(
                kb_res.modify_knockback(
                    game,
                    zombie,
                    "demo:no_such_damage",
                    Some(player),
                    None,
                    1.0
                ),
                None
            );

            // Entities in another level (after switching to the Nether) are refused.
            let back = game
                .enter_command_level(crate::game::Dim::Nether)
                .expect("enter nether");
            assert_eq!(
                kb_res.modify_knockback(game, zombie, "minecraft:player_attack", None, None, 1.0),
                None
            );
            assert_eq!(
                kb_res.modify_knockback(
                    game,
                    player,
                    "minecraft:player_attack",
                    Some(zombie),
                    None,
                    1.0
                ),
                None
            );
            assert_eq!(
                kb_res.modify_knockback(
                    game,
                    player,
                    "minecraft:player_attack",
                    None,
                    Some(zombie),
                    1.0
                ),
                None
            );
            game.enter_command_level(back);
        });
    }
}

/// Supply the gameplay component snapshot to the shared stack rule.
pub(in crate::game) fn stack_can_be_hurt_by(
    models: &horizon_assets::item_model::ItemModels,
    catalog: &horizon_world::damage_source::Catalog,
    stack: &ItemStack,
    name: &str,
) -> Option<bool> {
    let default = models
        .prototypes
        .get(stack.item.as_ref())
        .and_then(|components| components.get("minecraft:damage_resistant"));
    horizon_client::item_damage::stack_can_be_hurt_by(default, catalog, stack, name)
}

pub(in crate::game) fn item_damage_resolver<'a>(
    models: &'a horizon_assets::item_model::ItemModels,
    catalog: &'a horizon_world::damage_source::Catalog,
) -> impl Fn(&ItemStack, &str) -> bool + 'a {
    move |stack, damage| stack_can_be_hurt_by(models, catalog, stack, damage).unwrap_or(true)
}

fn resolve_jukebox_song(
    stack: &ItemStack,
    items: &horizon_client::items::Items,
    remote_registries: Option<&horizon_protocol::registry::Dynamic>,
) -> Option<mod_api::JukeboxSongInfo> {
    let raw_song = super::jukebox::song_of_record(stack, items)?;
    let song_id = mod_api::Identifier::parse(&raw_song).ok()?;
    let song_key = song_id.to_string();
    if let Some(remote) = remote_registries {
        let entries = remote.registries.get("minecraft:jukebox_song")?;
        let (_, synced_data) = entries.iter().find(|(name, _)| name == &song_key)?;
        return match synced_data {
            Some(tag) => song_info_from_tag(song_id, tag),
            None => song_info_from_song(song_id, items.songs.get(&song_key)?),
        };
    }
    song_info_from_song(song_id, items.songs.get(&song_key)?)
}

fn song_info_from_song(
    id: mod_api::Identifier,
    song: &horizon_items::items::Song,
) -> Option<mod_api::JukeboxSongInfo> {
    use super::api_values::TryIntoApi;
    let sound_event = mod_api::Identifier::parse(&song.sound).ok()?;
    let length_ticks = u32::try_from(song.length_ticks).ok()?;
    let comparator_output = u8::try_from(song.comparator).ok()?;
    let description = horizon_client::scoreboard::comp_text(&song.description)
        .try_into_api()
        .ok()?;
    Some(mod_api::JukeboxSongInfo::new(
        id,
        sound_event,
        length_ticks,
        comparator_output,
        description,
    ))
}

fn song_info_from_tag(id: mod_api::Identifier, tag: &Tag) -> Option<mod_api::JukeboxSongInfo> {
    use super::api_values::TryIntoApi;
    let sound_str = match tag.get("sound_event")? {
        Tag::String(s) => s.to_string_lossy(),
        other => match other.get("sound_id")? {
            Tag::String(s) => s.to_string_lossy(),
            _ => return None,
        },
    };
    let sound_event = mod_api::Identifier::parse(&sound_str).ok()?;
    let length_seconds = match tag.get("length_in_seconds")? {
        Tag::Float(bits) => f32::from_bits(*bits),
        Tag::Double(bits) => f64::from_bits(*bits) as f32,
        Tag::Byte(v) => f32::from(*v),
        Tag::Short(v) => f32::from(*v),
        Tag::Int(v) => *v as f32,
        Tag::Long(v) => *v as f32,
        _ => return None,
    };
    if !length_seconds.is_finite() || length_seconds < 0.0 {
        return None;
    }
    let length_ticks = u32::try_from((length_seconds * 20.0).ceil() as i64).ok()?;
    let comparator_raw = match tag.get("comparator_output") {
        Some(Tag::Byte(v)) => i64::from(*v),
        Some(Tag::Short(v)) => i64::from(*v),
        Some(Tag::Int(v)) => i64::from(*v),
        Some(Tag::Long(v)) => *v,
        None => 0,
        Some(_) => return None,
    };
    let comparator_output = u8::try_from(comparator_raw).ok()?;
    let desc_json = tag
        .get("description")
        .map(horizon_client::scoreboard::tag_to_json)
        .unwrap_or(serde_json::Value::Null);
    let description = horizon_client::scoreboard::comp_text(&desc_json)
        .try_into_api()
        .ok()?;
    Some(mod_api::JukeboxSongInfo::new(
        id,
        sound_event,
        length_ticks,
        comparator_output,
        description,
    ))
}

#[cfg(test)]
mod jukebox_song_tests {
    use super::*;
    use horizon_client::items::{ItemInfo, Items};
    use horizon_items::items::Song;
    use horizon_protocol::registry::Dynamic;
    use std::sync::Arc;

    #[test]
    fn resolve_jukebox_song_reads_default_override_removal_and_remote_synced_songs() {
        let mut items = Items::for_tests(Default::default());
        Arc::make_mut(&mut items.items).insert(
            "minecraft:music_disc_13".into(),
            ItemInfo {
                id: Arc::from("minecraft:music_disc_13"),
                jukebox_song: Some("minecraft:13".into()),
                ..Default::default()
            },
        );
        Arc::make_mut(&mut items.items).insert(
            "minecraft:stone".into(),
            ItemInfo {
                id: Arc::from("minecraft:stone"),
                ..Default::default()
            },
        );
        items.songs.insert(
            "minecraft:13".into(),
            Song {
                sound: "minecraft:music_disc.13".into(),
                length_ticks: 3560,
                comparator: 1,
                description: serde_json::json!({"translate": "jukebox_song.minecraft.13"}),
            },
        );
        items.songs.insert(
            "minecraft:cat".into(),
            Song {
                sound: "minecraft:music_disc.cat".into(),
                length_ticks: 3700,
                comparator: 2,
                description: serde_json::json!({"translate": "jukebox_song.minecraft.cat"}),
            },
        );
        items.songs.insert(
            "mymod:local_only".into(),
            Song {
                sound: "mymod:music_disc.local".into(),
                length_ticks: 200,
                comparator: 7,
                description: serde_json::json!("Local Tune"),
            },
        );

        // Vanilla disc uses item default.
        let disc = ItemStack::new("minecraft:music_disc_13", 1);
        let info = resolve_jukebox_song(&disc, &items, None).expect("default disc song");
        assert_eq!(info.id, mod_api::Identifier::parse("minecraft:13").unwrap());
        assert_eq!(
            info.sound_event,
            mod_api::Identifier::parse("minecraft:music_disc.13").unwrap()
        );
        assert_eq!(info.length_ticks, 3560);
        assert_eq!(info.comparator_output, 1);
        assert_eq!(
            info.description,
            mod_api::Text::translate("jukebox_song.minecraft.13", Vec::new())
        );

        // Per-stack override to a custom/mod song.
        let mut overridden = disc.clone();
        overridden.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("mymod:local_only".into())),
        );
        let custom = resolve_jukebox_song(&overridden, &items, None).expect("overridden song");
        assert_eq!(
            custom.id,
            mod_api::Identifier::parse("mymod:local_only").unwrap()
        );
        assert_eq!(custom.length_ticks, 200);
        assert_eq!(custom.comparator_output, 7);
        assert_eq!(custom.description, mod_api::Text::literal("Local Tune"));

        // Unqualified override resolves in the minecraft namespace.
        let mut unqualified = disc.clone();
        unqualified.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("cat".into())),
        );
        let cat = resolve_jukebox_song(&unqualified, &items, None).expect("unqualified cat");
        assert_eq!(cat.id, mod_api::Identifier::parse("minecraft:cat").unwrap());
        assert_eq!(cat.comparator_output, 2);

        // Removed component returns None.
        let mut removed = disc.clone();
        removed.data_mut().set_other(
            "!minecraft:jukebox_playable",
            Some(Tag::Compound(Default::default())),
        );
        assert_eq!(resolve_jukebox_song(&removed, &items, None), None);

        // Non-disc stack without component returns None.
        let stone = ItemStack::new("minecraft:stone", 1);
        assert_eq!(resolve_jukebox_song(&stone, &items, None), None);

        // Non-string (inline) component returns None.
        let mut inline = disc.clone();
        inline.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::compound([(
                "length_in_seconds",
                Tag::Float(10.0_f32.to_bits()),
            )])),
        );
        assert_eq!(resolve_jukebox_song(&inline, &items, None), None);

        // Unknown song id returns None.
        let mut unknown = disc.clone();
        unknown.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("mymod:missing".into())),
        );
        assert_eq!(resolve_jukebox_song(&unknown, &items, None), None);

        // Remote client: synced custom tag, known-pack fallback (None), and local-only exclusion.
        let mut remote = Dynamic::default();
        let synced_tag = Tag::compound([
            ("sound_event", Tag::String("mypack:music.remote".into())),
            ("length_in_seconds", Tag::Float(12.5_f32.to_bits())),
            ("comparator_output", Tag::Byte(9)),
            (
                "description",
                Tag::compound([(
                    "translate",
                    Tag::String("jukebox_song.mypack.remote".into()),
                )]),
            ),
        ]);
        remote.registries.insert(
            "minecraft:jukebox_song".into(),
            vec![
                ("minecraft:13".into(), None),
                ("mypack:remote_song".into(), Some(synced_tag)),
            ],
        );

        // Known-pack entry falls back to items.songs.
        let known_pack =
            resolve_jukebox_song(&disc, &items, Some(&remote)).expect("known-pack fallback");
        assert_eq!(known_pack, info);

        // Synced custom entry decodes from the server's NBT tag.
        let mut remote_disc = disc.clone();
        remote_disc.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("mypack:remote_song".into())),
        );
        let synced =
            resolve_jukebox_song(&remote_disc, &items, Some(&remote)).expect("synced remote song");
        assert_eq!(
            synced.id,
            mod_api::Identifier::parse("mypack:remote_song").unwrap()
        );
        assert_eq!(
            synced.sound_event,
            mod_api::Identifier::parse("mypack:music.remote").unwrap()
        );
        assert_eq!(synced.length_ticks, 250);
        assert_eq!(synced.comparator_output, 9);
        assert_eq!(
            synced.description,
            mod_api::Text::translate("jukebox_song.mypack.remote", Vec::new())
        );

        // Local-only song absent from the server's synced registry returns None.
        assert_eq!(
            resolve_jukebox_song(&overridden, &items, Some(&remote)),
            None
        );
    }
}
