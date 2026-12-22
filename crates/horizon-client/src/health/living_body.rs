//! Read-only live borrows of living entity storage, shared by `LivingRef` reads and damage-hook
//! views (`HitHost::victim`, `HitHost::causing`).

/// Extra player fields that live on `Game` outside `PlayerMotion`, lent alongside `DamageLevel`
/// during a player hit.
#[derive(Clone, Copy)]
pub struct PlayerHitExtra<'a> {
    pub uuid: Option<u128>,
    pub effects: Option<&'a crate::effects::PlayerEffects>,
    pub main_hand: Option<&'a crate::items::ItemStack>,
    pub off_hand: Option<&'a crate::items::ItemStack>,
    pub attachments: Option<&'a horizon_mod_runtime::attachments::Attachments>,
}

/// Read-only live borrow of a player's storage (acting player or guest).
#[derive(Clone, Copy)]
pub struct PlayerBody<'a> {
    pub entity_id: i32,
    pub uuid: Option<u128>,
    pub health: f32,
    pub absorption: f32,
    pub attributes: Option<&'a crate::health::Attributes>,
    pub effects: Option<&'a crate::effects::PlayerEffects>,
    pub main_hand: Option<&'a crate::items::ItemStack>,
    pub off_hand: Option<&'a crate::items::ItemStack>,
    pub attachments: Option<&'a horizon_mod_runtime::attachments::Attachments>,
}

/// Read-only live borrow of the ender dragon.
#[derive(Clone, Copy)]
pub struct SimpleBody<'a> {
    pub entity_id: i32,
    pub health: f32,
    pub max_health: f32,
    pub no_ai: bool,
    pub live: &'a crate::living_attributes::LivingAttributes,
    pub equipment: &'a horizon_items::equipment::Equipment,
    pub attachments: Option<&'a horizon_mod_runtime::attachments::Attachments>,
}

/// Read-only live borrow of a living entity's storage.
#[derive(Clone, Copy)]
pub enum LivingBody<'a> {
    Mob(&'a crate::mobs::Mob),
    Player(PlayerBody<'a>),
    Dragon(SimpleBody<'a>),
}

impl<'a> LivingBody<'a> {
    /// Network entity id of this living entity.
    pub fn entity_id(&self) -> i32 {
        match self {
            Self::Mob(mob) => mob.id as i32,
            Self::Player(player) => player.entity_id,
            Self::Dragon(body) => body.entity_id,
        }
    }

    /// Namespaced registry entity type id (`minecraft:zombie`, `minecraft:player`, ...).
    pub fn kind_name(&self) -> &str {
        match self {
            Self::Mob(mob) => &mob.kind.id,
            Self::Player(_) => "minecraft:player",
            Self::Dragon(_) => "minecraft:ender_dragon",
        }
    }

    /// Attachment holder (`Holder::Player(uuid)` for a player with a UUID, else `Holder::Entity`).
    pub fn holder(&self) -> horizon_mod_runtime::attachments::Holder {
        use horizon_mod_runtime::attachments::Holder;
        match self {
            Self::Mob(mob) => Holder::Entity(mob.id),
            Self::Player(player) => match player.uuid {
                Some(uuid) => Holder::Player(uuid),
                None => Holder::Entity(player.entity_id as u32),
            },
            Self::Dragon(body) => Holder::Entity(body.entity_id as u32),
        }
    }

    /// Read-only borrow of this entity's inline attachment map, if stored on the body (players).
    /// Non-player entities keep their attachments in `DamageLevel::entity_attachments`.
    pub fn attachments(&self) -> Option<&'a horizon_mod_runtime::attachments::Attachments> {
        match self {
            Self::Player(player) => player.attachments,
            Self::Mob(_) => None,
            Self::Dragon(body) => body.attachments,
        }
    }
}

/// Read-only live view of a living entity implementing [`mod_api::LivingEntityView`], lent to
/// heal and motion hooks (`living_heal`, `living_jump_power`, `living_speed`,
/// `living_flying_speed`).
#[derive(Clone, Copy)]
pub enum LiveEntityView<'a> {
    Mob {
        mob: &'a crate::mobs::Mob,
        attributes: Option<&'a std::sync::Arc<horizon_world::attributes::entity::Catalog>>,
    },
    Player {
        id: u32,
        health: f32,
        absorption: f32,
        attributes: &'a crate::health::Attributes,
        effects: &'a [crate::effects::EffectInstance],
    },
    Bare {
        id: u32,
        kind: &'a str,
    },
}

impl<'a> LiveEntityView<'a> {
    /// Borrow a live mob for read-only inspection inside a heal or motion hook.
    pub fn mob(
        mob: &'a crate::mobs::Mob,
        attributes: Option<&'a std::sync::Arc<horizon_world::attributes::entity::Catalog>>,
    ) -> Self {
        Self::Mob { mob, attributes }
    }

    /// Borrow a live [`PlayerMotion`] (with optional explicit effects slice, falling back to
    /// `player.status.active_effects`) for read-only inspection inside a heal or motion hook.
    pub fn player(
        player: &'a crate::motion::PlayerMotion,
        effects: Option<&'a [crate::effects::EffectInstance]>,
    ) -> Self {
        Self::Player {
            id: player.entity_id as u32,
            health: player.health.health(),
            absorption: player.health.absorption(),
            attributes: &player.attributes,
            effects: effects.unwrap_or(&player.status.active_effects),
        }
    }

    /// Borrow split player fields (e.g. inside `FoodData::tick`) for read-only inspection.
    pub fn player_parts(
        id: u32,
        health: f32,
        absorption: f32,
        attributes: &'a crate::health::Attributes,
        effects: &'a [crate::effects::EffectInstance],
    ) -> Self {
        Self::Player {
            id,
            health,
            absorption,
            attributes,
            effects,
        }
    }

    /// Minimal identity-only view for synthetic tests that have no backing entity storage.
    pub fn bare(id: u32, kind: &'a str) -> Self {
        Self::Bare { id, kind }
    }

    fn player_effect(e: &crate::effects::EffectInstance) -> Option<mod_api::ActiveEffect> {
        let index = e.registry_index?;
        let id = mod_api::__private::effect_key_by_index(index)?;
        Some(mod_api::ActiveEffect::from(
            mod_api::__private::built::ActiveEffect {
                id,
                duration: e.duration,
                amplifier: e.amplifier,
                ambient: e.ambient,
                visible: e.visible,
                show_icon: e.show_icon,
            },
        ))
    }

    fn mob_effect(
        m: &crate::mobs::Mob,
        e: &crate::mobs::StoredEffect,
    ) -> Option<mod_api::ActiveEffect> {
        let index = e.registry_index?;
        let id = mod_api::__private::effect_key_by_index(index)?;
        Some(mod_api::ActiveEffect::from(
            mod_api::__private::built::ActiveEffect {
                id,
                duration: e.duration,
                amplifier: e.amplifier,
                ambient: m.extra.ambient_effects.contains(&e.id),
                visible: !m.extra.hidden_effects.contains(&e.id),
                show_icon: e.show_icon,
            },
        ))
    }

    fn read_attribute(
        &self,
        id: &str,
        kind: horizon_world::attribute_map::ValueKind,
    ) -> Option<f64> {
        match *self {
            Self::Mob { mob, attributes } => {
                let catalog = attributes?;
                mob.extra.live.read(catalog, &mob.kind.id, id, kind, || {
                    crate::entity_nbt::attribute_entries(mob)
                        .into_iter()
                        .map(|(_, entry)| entry)
                        .collect()
                })
            }
            Self::Player { attributes, .. } => {
                let key = attributes.key(id)?;
                attributes.value(Some(key), kind).ok()
            }
            Self::Bare { .. } => None,
        }
    }
}

impl mod_api::LivingEntityView for LiveEntityView<'_> {
    fn id(&self) -> u32 {
        match *self {
            Self::Mob { mob, .. } => mob.id,
            Self::Player { id, .. } => id,
            Self::Bare { id, .. } => id,
        }
    }

    fn kind(&self) -> Option<mod_api::EntityTypeKey> {
        let name = match *self {
            Self::Mob { mob, .. } => mob.kind.id.as_str(),
            Self::Player { .. } => "minecraft:player",
            Self::Bare { kind, .. } => kind,
        };
        mod_api::__private::resolved_entity_type_key(name)
    }

    fn health(&self) -> Option<f32> {
        match *self {
            Self::Mob { mob, .. } => Some(mob.health),
            Self::Player { health, .. } => Some(health),
            Self::Bare { .. } => None,
        }
    }

    fn absorption(&self) -> Option<f32> {
        match *self {
            Self::Mob { mob, .. } => Some(mob.absorption),
            Self::Player { absorption, .. } => Some(absorption),
            Self::Bare { .. } => None,
        }
    }

    fn max_health(&self) -> Option<f32> {
        match *self {
            Self::Mob { mob, .. } => Some(mob.attrs.max_health),
            Self::Player { .. } => self
                .read_attribute(
                    "minecraft:max_health",
                    horizon_world::attribute_map::ValueKind::Computed,
                )
                .map(|max| max as f32),
            Self::Bare { .. } => None,
        }
    }

    fn effect(&self, effect: mod_api::EffectKey) -> Option<mod_api::ActiveEffect> {
        let def = mod_api::__private::effect_index(effect)
            .and_then(horizon_client_core::potions::effect_by_index)?;
        match *self {
            Self::Mob { mob, .. } => {
                let e = mob
                    .extra
                    .effects
                    .iter()
                    .find(|e| e.registry_index == Some(def.index))?;
                Self::mob_effect(mob, e)
            }
            Self::Player { effects, .. } => {
                let e = effects
                    .iter()
                    .find(|e| e.registry_index == Some(def.index))?;
                Self::player_effect(e)
            }
            Self::Bare { .. } => None,
        }
    }

    fn effects(&self) -> Option<Vec<mod_api::ActiveEffect>> {
        match *self {
            Self::Mob { mob, .. } => Some(
                mob.extra
                    .effects
                    .iter()
                    .filter_map(|e| Self::mob_effect(mob, e))
                    .collect(),
            ),
            Self::Player { effects, .. } => {
                Some(effects.iter().filter_map(Self::player_effect).collect())
            }
            Self::Bare { .. } => None,
        }
    }

    fn potion_affected(&self, effect: mod_api::EffectKey) -> bool {
        let Some(def) = mod_api::__private::effect_index(effect)
            .and_then(horizon_client_core::potions::effect_by_index)
        else {
            return false;
        };
        match *self {
            Self::Mob { mob, .. } => mob
                .extra
                .effects
                .iter()
                .any(|e| e.registry_index == Some(def.index)),
            Self::Player { effects, .. } => {
                effects.iter().any(|e| e.registry_index == Some(def.index))
            }
            Self::Bare { .. } => false,
        }
    }

    fn attribute_value(&self, id: &str) -> Option<f64> {
        self.read_attribute(id, horizon_world::attribute_map::ValueKind::Computed)
    }

    fn attribute_base_value(&self, id: &str) -> Option<f64> {
        self.read_attribute(id, horizon_world::attribute_map::ValueKind::Base)
    }

    fn no_ai(&self) -> Option<bool> {
        match *self {
            Self::Mob { mob, .. } => Some(mob.no_ai),
            Self::Player { .. } | Self::Bare { .. } => None,
        }
    }
}
