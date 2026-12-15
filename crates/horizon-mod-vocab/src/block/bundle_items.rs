use crate::{
    ComponentId, Host, Identifier, ItemBar, ItemPlace, ItemResource, ItemStack, NoBackend,
    ResourceHandler, ServerHost, Transaction, backend_of,
};

/// Why reading or updating a bundle component failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BundleReadError {
    /// The host has no game backend for this operation.
    Unavailable,
    /// The component payload is not a valid list of registered item stacks,
    /// or a nested bundle component has an unsupported format.
    UnsupportedFormat,
    /// The bundle's weight arithmetic overflowed vanilla's `Fraction` bounds,
    /// or the configured capacity multiplier is outside `1..=i32::MAX`.
    ExcessiveWeight,
}

impl std::fmt::Display for BundleReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("bundle backend unavailable"),
            Self::UnsupportedFormat => f.write_str("unsupported bundle component format"),
            Self::ExcessiveWeight => f.write_str("excessive total bundle weight"),
        }
    }
}

impl std::error::Error for BundleReadError {}

impl NoBackend for BundleReadError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl From<crate::StackWriteError> for BundleReadError {
    fn from(error: crate::StackWriteError) -> Self {
        match error {
            crate::StackWriteError::Unavailable => Self::Unavailable,
            _ => Self::UnsupportedFormat,
        }
    }
}

/// Occupancy and fullness-bar metrics computed from a bundle's decoded contents.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct BundleMetrics {
    /// Relative fullness in `0.0..=1.0`, matching `BundleItem.getFullnessDisplay`.
    pub fullness: f32,
    /// Whether occupied weight has reached or exceeded the bundle's capacity.
    pub full: bool,
    /// The fullness bar (`width` out of 13 and RGB `color`), or `None` when empty.
    pub bar: Option<ItemBar>,
}

impl BundleMetrics {
    /// Build bundle metrics from normalized fullness, full state, and optional bar.
    pub fn new(fullness: f32, full: bool, bar: Option<ItemBar>) -> Self {
        Self {
            fullness,
            full,
            bar,
        }
    }
}

/// Configuration for bundle-like storage on a data component: its component id,
/// whole-number capacity multiplier, and optional item tag filter.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: all fields are private; mods build configs via `BundleConfig::vanilla` / `new`.
#[derive(horizon_mod_api_macros::Wire)]
pub struct BundleConfig {
    component: ComponentId,
    capacity_multiplier: u32,
    allowed_tag: Option<Identifier>,
}

impl BundleConfig {
    /// Vanilla `minecraft:bundle_contents` with capacity multiplier `1` and no tag filter.
    pub fn vanilla() -> Self {
        Self {
            component: ComponentId::new("minecraft:bundle_contents")
                .expect("built-in bundle_contents id"),
            capacity_multiplier: 1,
            allowed_tag: None,
        }
    }

    /// A custom bundle configuration backed by registered data component `component`,
    /// defaulting to capacity multiplier `1` and no tag filter.
    pub fn new(component: ComponentId) -> Self {
        Self {
            component,
            capacity_multiplier: 1,
            allowed_tag: None,
        }
    }

    /// Set the whole-number capacity multiplier (must be in `1..=i32::MAX` when evaluated).
    pub fn with_capacity_multiplier(mut self, capacity_multiplier: u32) -> Self {
        self.capacity_multiplier = capacity_multiplier;
        self
    }

    /// Restrict insertions to items belonging to item tag `tag`.
    pub fn with_allowed_tag(mut self, tag: Identifier) -> Self {
        self.allowed_tag = Some(tag);
        self
    }

    /// The component id storing this bundle's contents list.
    pub fn component(&self) -> &ComponentId {
        &self.component
    }

    /// The whole-number capacity multiplier relative to a vanilla bundle.
    pub fn capacity_multiplier(&self) -> u32 {
        self.capacity_multiplier
    }

    /// Optional item tag restricting which items may be inserted.
    pub fn allowed_tag(&self) -> Option<&Identifier> {
        self.allowed_tag.as_ref()
    }

    /// Read the stacks stored in `stack`'s configured bundle component, front first.
    /// Returns `Ok(None)` when `stack` does not carry the component or is empty.
    pub fn slots(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
    ) -> Result<Option<Vec<Option<ItemStack>>>, BundleReadError> {
        backend_of(host)
            .ok_or(BundleReadError::Unavailable)?
            .item_bundle_slots_configured(stack, self)
    }

    /// Remaining capacity for `item` in `slot` (slot 0 only) of one item of `stack`.
    pub fn capacity(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
        slot: usize,
        item: &ItemStack,
    ) -> Result<u32, BundleReadError> {
        backend_of(host)
            .ok_or(BundleReadError::Unavailable)?
            .item_bundle_capacity_configured(stack, self, slot, item)
    }

    /// Insert as much of `item` as fits into `slot` (slot 0 only) of one item of `stack`,
    /// returning `(moved, changed_bundle)` or `Ok(None)` when `stack` lacks the component.
    pub fn insert_slot(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
        slot: usize,
        item: &ItemStack,
    ) -> Result<Option<(u32, ItemStack)>, BundleReadError> {
        backend_of(host)
            .ok_or(BundleReadError::Unavailable)?
            .item_bundle_insert_slot_configured(stack, self, slot, item)
    }

    /// Extract up to `max` items from the front stack (`slot == 0`) of one item of `stack`,
    /// returning `(taken, changed_bundle)` or `Ok(None)` when `stack` lacks the component.
    pub fn extract(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
        slot: usize,
        max: u32,
    ) -> Result<Option<(Option<ItemStack>, ItemStack)>, BundleReadError> {
        backend_of(host)
            .ok_or(BundleReadError::Unavailable)?
            .item_bundle_extract_configured(stack, self, slot, max)
    }

    /// Compute fullness and bar metrics from `stack`'s configured bundle component.
    /// Ask once per hook call: each call decodes and weighs the contents list.
    pub fn metrics(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
    ) -> Result<Option<BundleMetrics>, BundleReadError> {
        backend_of(host)
            .ok_or(BundleReadError::Unavailable)?
            .item_bundle_metrics(stack, self)
    }
}

/// A bundle's item handler at a place, using the game's shared bundle weight rules.
/// Inserts move their stack to the front; only the front stack can be extracted.
/// Writes exchange one item in the caller's transaction, so aborts restore its contents.
/// A mod can return this helper from its own `ITEM_ITEMS` provider.
// no wire: the handler is reached through the ResourceHandler capability proxy.
// exhaustive: its fields are private; a mod builds it with `BundleItems::new` or `with_config`.
pub struct BundleItems {
    place: ItemPlace,
    config: BundleConfig,
}
impl BundleItems {
    /// Handle the bundle-like item at `place`, carrying `minecraft:bundle_contents`.
    pub fn new(place: ItemPlace) -> Self {
        Self {
            place,
            config: BundleConfig::vanilla(),
        }
    }

    /// Handle the bundle-like item at `place` using custom bundle configuration `config`.
    pub fn with_config(place: ItemPlace, config: BundleConfig) -> Self {
        Self { place, config }
    }
}
impl BundleItems {
    fn slot(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemStack> {
        let held = self.place.stack(host)?;
        self.config.slots(host, &held).ok()??.get(index)?.clone()
    }
    /// Rewrites one item at `self.place` as `changed`: `moved` when that goes through, else 0.
    fn rewrite(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        changed: &ItemStack,
        moved: u32,
    ) -> u32 {
        match self.place.exchange(host, tx, &ItemResource::of(changed), 1) {
            1 => moved,
            _ => 0,
        }
    }
}
impl ResourceHandler<ItemResource> for BundleItems {
    fn size(&self, host: &mut dyn ServerHost) -> usize {
        self.place
            .stack(host)
            .and_then(|held| self.config.slots(host, &held).ok().flatten())
            .map_or(0, |slots| slots.len().max(1))
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
        Some(ItemResource::of(&self.slot(host, index)?))
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        self.slot(host, index).map_or(0, |stack| stack.count())
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &ItemResource) -> u32 {
        self.place.stack(host).map_or(0, |held| {
            self.config
                .capacity(host, &held, index, resource.as_stack())
                .unwrap_or(0)
        })
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        let Some(offer) = resource.to_stack(amount) else {
            return 0;
        };
        let Some((went, changed)) = self.place.stack(host).and_then(|held| {
            self.config
                .insert_slot(host, &held, index, &offer)
                .ok()
                .flatten()
        }) else {
            return 0;
        };
        match went {
            0 => 0,
            went => self.rewrite(host, tx, &changed, went.min(amount)),
        }
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        if !self
            .slot(host, index)
            .is_some_and(|held| resource.matches(&held))
        {
            return 0;
        }
        let Some((Some(out), changed)) = self.place.stack(host).and_then(|held| {
            self.config
                .extract(host, &held, index, amount)
                .ok()
                .flatten()
        }) else {
            return 0;
        };
        self.rewrite(host, tx, &changed, out.count().min(amount))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoBackendHost;
    impl Host for NoBackendHost {}
    crate::impl_host_areas!(NoBackendHost);

    #[test]
    fn bundle_config_builders_and_getters() {
        let vanilla = BundleConfig::vanilla();
        assert_eq!(vanilla.component().as_str(), "minecraft:bundle_contents");
        assert_eq!(vanilla.capacity_multiplier(), 1);
        assert_eq!(vanilla.allowed_tag(), None);

        let tag = Identifier::parse("minecraft:arrows").unwrap();
        let custom = BundleConfig::new(ComponentId::new("mymod:quiver_contents").unwrap())
            .with_capacity_multiplier(4)
            .with_allowed_tag(tag.clone());
        assert_eq!(custom.component().as_str(), "mymod:quiver_contents");
        assert_eq!(custom.capacity_multiplier(), 4);
        assert_eq!(custom.allowed_tag(), Some(&tag));
    }

    #[test]
    fn bundle_config_helpers_return_unavailable_without_backend() {
        let config = BundleConfig::vanilla();
        let host = NoBackendHost;
        let stack = ItemStack::of(crate::ItemKey(0));
        assert_eq!(
            config.slots(&host, &stack),
            Err(BundleReadError::Unavailable)
        );
        assert_eq!(
            config.capacity(&host, &stack, 0, &stack),
            Err(BundleReadError::Unavailable)
        );
        assert_eq!(
            config.insert_slot(&host, &stack, 0, &stack),
            Err(BundleReadError::Unavailable)
        );
        assert_eq!(
            config.extract(&host, &stack, 0, 1),
            Err(BundleReadError::Unavailable)
        );
        assert_eq!(
            config.metrics(&host, &stack),
            Err(BundleReadError::Unavailable)
        );
    }
}
