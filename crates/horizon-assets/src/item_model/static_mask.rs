//! Static classification and component-dependency masks for [`ItemModelNode`] trees.
use super::{
    ConditionProperty, ItemModelNode, ItemModels, NumericProperty, SelectProperty, TintSource,
    enchantments_present, int,
};

/// Bitmask of stack component families read by a context-independent [`ItemModelNode`] tree.
///
/// Any tree that returns `Some(mask)` from [`ItemModelNode::static_component_mask`] depends
/// solely on the stack's item id, [`super::DisplayContext`], and the component families set in
/// `mask` (never on [`super::OwnerState`], [`super::LevelState`], `seed`, `stack.count`,
/// [`super::ItemEnv`], or special/mod renderers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StaticComponentMask(u8);

impl StaticComponentMask {
    pub const EMPTY: Self = Self(0);
    /// Foil (`minecraft:enchantment_glint_override`, `minecraft:enchantments`, and
    /// `minecraft:lodestone_tracker` for `minecraft:compass`).
    pub const FOIL: Self = Self(1 << 0);
    /// `minecraft:dyed_color`.
    pub const DYE: Self = Self(1 << 1);
    /// `minecraft:trim` (material).
    pub const TRIM: Self = Self(1 << 2);
    /// `minecraft:custom_model_data`.
    pub const CUSTOM_MODEL_DATA: Self = Self(1 << 3);
    /// `minecraft:damage`, `minecraft:max_damage`, `minecraft:unbreakable`.
    pub const DAMAGE: Self = Self(1 << 4);
    /// `minecraft:firework_explosion`.
    pub const FIREWORK_EXPLOSION: Self = Self(1 << 5);
    /// `minecraft:block_state`.
    pub const BLOCK_STATE: Self = Self(1 << 6);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
    pub const fn has_extras(self) -> bool {
        (self.0 & !Self::FOIL.0) != 0
    }
}

impl ItemModelNode {
    /// Whether this node tree always resolves to the exact same layers, transforms, and tints
    /// for a plain stack (no component patch) regardless of [`super::Context`] (owner, level,
    /// display context, seed, count) or [`super::ItemEnv`] callbacks.
    pub fn is_static_without_components(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Model(leaf) => leaf.tints.iter().all(TintSource::is_constant),
            Self::Composite { models, .. } => models.iter().all(Self::is_static_without_components),
            Self::Condition { .. }
            | Self::Select { .. }
            | Self::RangeDispatch { .. }
            | Self::Special { .. }
            | Self::RegisteredSpecial { .. }
            | Self::FluidContainer(_)
            | Self::BundleSelectedItem
            | Self::Registered { .. } => false,
        }
    }

    /// If this node tree depends solely on the stack's item id, [`super::DisplayContext`], and
    /// the tracked stack component families, returns the exact [`StaticComponentMask`] of
    /// components it can read; returns `None` for any tree that reads
    /// owner/level/seed/count/`ItemEnv` or unhandled component predicates/selects or special/mod
    /// renderers.
    pub fn static_component_mask(&self) -> Option<StaticComponentMask> {
        match self {
            Self::Empty => Some(StaticComponentMask::EMPTY),
            Self::Model(leaf) => {
                let mut mask = StaticComponentMask::FOIL;
                for tint in &leaf.tints {
                    match tint {
                        TintSource::Constant(_) => {}
                        TintSource::Dye(_) => mask = mask.union(StaticComponentMask::DYE),
                        TintSource::CustomModelData { .. } => {
                            mask = mask.union(StaticComponentMask::CUSTOM_MODEL_DATA);
                        }
                        TintSource::Firework(_) => {
                            mask = mask.union(StaticComponentMask::FIREWORK_EXPLOSION);
                        }
                        TintSource::Grass { .. }
                        | TintSource::Potion(_)
                        | TintSource::Team(_)
                        | TintSource::Mod { .. } => return None,
                    }
                }
                Some(mask)
            }
            Self::Composite { models, .. } => {
                let mut mask = StaticComponentMask::EMPTY;
                for model in models {
                    mask = mask.union(model.static_component_mask()?);
                }
                Some(mask)
            }
            Self::Condition {
                property,
                on_true,
                on_false,
                ..
            } => {
                let prop_mask = match property {
                    ConditionProperty::CustomModelData(_) => StaticComponentMask::CUSTOM_MODEL_DATA,
                    ConditionProperty::Broken | ConditionProperty::Damaged => {
                        StaticComponentMask::DAMAGE
                    }
                    ConditionProperty::Custom(_)
                    | ConditionProperty::UsingItem
                    | ConditionProperty::FishingRodCast
                    | ConditionProperty::HasComponent { .. }
                    | ConditionProperty::BundleHasSelectedItem
                    | ConditionProperty::Selected
                    | ConditionProperty::Carried
                    | ConditionProperty::ExtendedView
                    | ConditionProperty::KeybindDown(_)
                    | ConditionProperty::ViewEntity
                    | ConditionProperty::Component(_) => return None,
                };
                Some(
                    prop_mask
                        .union(on_true.static_component_mask()?)
                        .union(on_false.static_component_mask()?),
                )
            }
            Self::Select {
                property,
                cases,
                fallback,
                ..
            } => {
                let prop_mask = match property {
                    SelectProperty::TrimMaterial => StaticComponentMask::TRIM,
                    SelectProperty::CustomModelData(_) => StaticComponentMask::CUSTOM_MODEL_DATA,
                    SelectProperty::BlockState(_) => StaticComponentMask::BLOCK_STATE,
                    SelectProperty::DisplayContext => StaticComponentMask::EMPTY,
                    SelectProperty::Custom(_)
                    | SelectProperty::MainHand
                    | SelectProperty::ChargeType
                    | SelectProperty::LocalTime { .. }
                    | SelectProperty::ContextEntityType
                    | SelectProperty::ContextDimension
                    | SelectProperty::Component(_) => return None,
                };
                let mut mask = prop_mask;
                for case in cases {
                    mask = mask.union(case.model.static_component_mask()?);
                }
                if let Some(fb) = fallback {
                    mask = mask.union(fb.static_component_mask()?);
                }
                Some(mask)
            }
            Self::RangeDispatch {
                property,
                entries,
                fallback,
                ..
            } => {
                let prop_mask = match property {
                    NumericProperty::CustomModelData(_) => StaticComponentMask::CUSTOM_MODEL_DATA,
                    NumericProperty::Damage { .. } => StaticComponentMask::DAMAGE,
                    NumericProperty::Custom(_)
                    | NumericProperty::BundleFullness
                    | NumericProperty::Compass { .. }
                    | NumericProperty::Cooldown
                    | NumericProperty::Count { .. }
                    | NumericProperty::CrossbowPull
                    | NumericProperty::Time { .. }
                    | NumericProperty::UseCycle(_)
                    | NumericProperty::UseDuration { .. } => return None,
                };
                let mut mask = prop_mask;
                for (_, model) in entries {
                    mask = mask.union(model.static_component_mask()?);
                }
                if let Some(fb) = fallback {
                    mask = mask.union(fb.static_component_mask()?);
                }
                Some(mask)
            }
            Self::Special { .. }
            | Self::RegisteredSpecial { .. }
            | Self::FluidContainer(_)
            | Self::BundleSelectedItem
            | Self::Registered { .. } => None,
        }
    }
}

impl ItemModels {
    /// Every loaded client item definition whose model tree is context-independent, paired with
    /// the exact [`StaticComponentMask`] of components it can read.
    pub fn static_definition_masks(&self) -> Vec<(String, StaticComponentMask)> {
        self.definitions
            .iter()
            .filter_map(|(id, def)| Some((id.clone(), def.model.static_component_mask()?)))
            .collect()
    }

    /// Every prototype item id (excluding `minecraft:air`) whose default `minecraft:item_model`
    /// points to a context-independent definition, paired with its [`StaticComponentMask`].
    pub fn static_component_item_masks(&self) -> Vec<(String, StaticComponentMask)> {
        self.prototypes
            .iter()
            .filter(|(item, _)| item.as_str() != "minecraft:air")
            .filter_map(|(item, proto)| {
                let model_id = proto.as_object()?.get("minecraft:item_model")?.as_str()?;
                let mask = self
                    .definition_for(model_id)?
                    .model
                    .static_component_mask()?;
                Some((item.clone(), mask))
            })
            .collect()
    }

    /// Default `minecraft:enchantment_glint_override` value on `item`'s prototype, if present.
    pub fn prototype_glint_override(&self, item: &str) -> Option<bool> {
        self.prototype(item)
            .get("minecraft:enchantment_glint_override")
            .map(|v| v.as_bool().unwrap_or(false))
    }

    /// Whether `item`'s prototype carries non-empty `minecraft:enchantments`.
    pub fn prototype_has_enchantments(&self, item: &str) -> bool {
        self.prototype(item)
            .get("minecraft:enchantments")
            .is_some_and(enchantments_present)
    }

    /// Whether `item`'s prototype carries `minecraft:lodestone_tracker`.
    pub fn prototype_has_lodestone_tracker(&self, item: &str) -> bool {
        self.prototype(item)
            .contains_key("minecraft:lodestone_tracker")
    }

    /// Whether `item`'s prototype carries a non-zero `minecraft:damage` default.
    pub fn prototype_has_nonzero_damage(&self, item: &str) -> bool {
        self.prototype(item)
            .get("minecraft:damage")
            .and_then(|v| int(v).ok())
            .is_some_and(|d| d != 0)
    }
}
