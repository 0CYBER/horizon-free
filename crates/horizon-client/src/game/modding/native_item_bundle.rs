//! Bundle-backed ITEM_ITEMS operations; the place handler owns transactional writes.
use super::Game;
use horizon_client::items::ItemStack;
use horizon_client::menu::container_items::{can_be_in_bundle, fits_inside_container_items};
use horizon_items::bundle::{BundleSpec, CustomBundleContents, CustomBundleError};

fn map_bundle_error(error: CustomBundleError) -> mod_api::BundleReadError {
    match error {
        CustomBundleError::Missing => mod_api::BundleReadError::Unavailable,
        CustomBundleError::UnsupportedFormat => mod_api::BundleReadError::UnsupportedFormat,
        CustomBundleError::Weight => mod_api::BundleReadError::ExcessiveWeight,
    }
}

fn bundle_spec(config: &mod_api::BundleConfig) -> BundleSpec<'_> {
    BundleSpec::new(config.component().as_str(), config.capacity_multiplier())
}

fn component_registered(component: &str) -> bool {
    component == BundleSpec::VANILLA.component
        || horizon_protocol::item::custom::id(component).is_some()
}

impl Game<'_> {
    fn open_bundle_contents(
        &self,
        stack: &ItemStack,
        config: &mod_api::BundleConfig,
    ) -> Result<Option<CustomBundleContents>, mod_api::BundleReadError> {
        let spec = bundle_spec(config);
        spec.capacity()
            .map_err(|_| mod_api::BundleReadError::ExcessiveWeight)?;
        if stack.count == 0 || !component_registered(spec.component) {
            return Ok(None);
        }
        match CustomBundleContents::of(self.res.items(), stack, spec) {
            Ok(contents) => Ok(Some(contents)),
            Err(CustomBundleError::Missing) => Ok(None),
            Err(error) => Err(map_bundle_error(error)),
        }
    }

    fn bundle_allows_tag(&self, config: &mod_api::BundleConfig, item: &ItemStack) -> bool {
        config
            .allowed_tag()
            .is_none_or(|tag| self.res.items().item_in_tag(&tag.to_string(), &item.item))
    }

    pub(in crate::game) fn item_bundle_slots(
        &self,
        stack: &ItemStack,
    ) -> Option<Vec<Option<ItemStack>>> {
        self.item_bundle_slots_configured(stack, &mod_api::BundleConfig::vanilla())
            .ok()
            .flatten()
    }

    pub(in crate::game) fn item_bundle_capacity(
        &self,
        stack: &ItemStack,
        slot: usize,
        item: &ItemStack,
    ) -> u32 {
        self.item_bundle_capacity_configured(stack, &mod_api::BundleConfig::vanilla(), slot, item)
            .unwrap_or(0)
    }

    pub(in crate::game) fn item_bundle_insert_slot(
        &self,
        stack: &ItemStack,
        slot: usize,
        item: &ItemStack,
    ) -> Option<(u32, ItemStack)> {
        self.item_bundle_insert_slot_configured(
            stack,
            &mod_api::BundleConfig::vanilla(),
            slot,
            item,
        )
        .ok()
        .flatten()
    }

    pub(in crate::game) fn item_bundle_extract(
        &self,
        stack: &ItemStack,
        slot: usize,
        max: u32,
    ) -> Option<(Option<ItemStack>, ItemStack)> {
        self.item_bundle_extract_configured(stack, &mod_api::BundleConfig::vanilla(), slot, max)
            .ok()
            .flatten()
    }

    pub(in crate::game) fn item_bundle_slots_configured(
        &self,
        stack: &ItemStack,
        config: &mod_api::BundleConfig,
    ) -> Result<Option<Vec<Option<ItemStack>>>, mod_api::BundleReadError> {
        let Some(contents) = self.open_bundle_contents(stack, config)? else {
            return Ok(None);
        };
        Ok(Some(contents.items().iter().cloned().map(Some).collect()))
    }

    pub(in crate::game) fn item_bundle_capacity_configured(
        &self,
        stack: &ItemStack,
        config: &mod_api::BundleConfig,
        slot: usize,
        item: &ItemStack,
    ) -> Result<u32, mod_api::BundleReadError> {
        let Some(contents) = self.open_bundle_contents(stack, config)? else {
            return Ok(0);
        };
        if slot != 0
            || !can_be_in_bundle(&self.loop_context, item)
            || !self.bundle_allows_tag(config, item)
        {
            return Ok(0);
        }
        contents
            .room_for(self.res.items(), item)
            .map_err(map_bundle_error)
    }

    pub(in crate::game) fn item_bundle_insert_slot_configured(
        &self,
        stack: &ItemStack,
        config: &mod_api::BundleConfig,
        slot: usize,
        item: &ItemStack,
    ) -> Result<Option<(u32, ItemStack)>, mod_api::BundleReadError> {
        let Some(mut contents) = self.open_bundle_contents(stack, config)? else {
            return Ok(None);
        };
        if slot != 0 {
            return Ok(Some((0, stack.clone())));
        }
        let fits = self.bundle_allows_tag(config, item)
            && fits_inside_container_items(&self.loop_context, item);
        let moved = contents
            .try_insert(self.res.items(), &mut item.clone(), fits)
            .map_err(map_bundle_error)?;
        if moved == 0 {
            return Ok(Some((0, stack.clone())));
        }
        let mut changed = stack.clone();
        changed.count = 1;
        contents
            .store(self.res.items(), &mut changed)
            .map_err(map_bundle_error)?;
        changed.data_mut().wire = Default::default();
        changed.tidy();
        Ok(Some((moved, changed)))
    }

    pub(in crate::game) fn item_bundle_extract_configured(
        &self,
        stack: &ItemStack,
        config: &mod_api::BundleConfig,
        slot: usize,
        max: u32,
    ) -> Result<Option<(Option<ItemStack>, ItemStack)>, mod_api::BundleReadError> {
        let Some(mut contents) = self.open_bundle_contents(stack, config)? else {
            return Ok(None);
        };
        if slot != 0 || max == 0 {
            return Ok(Some((None, stack.clone())));
        }
        let Some(out) = contents
            .extract_front(self.res.items(), max)
            .map_err(map_bundle_error)?
        else {
            return Ok(Some((None, stack.clone())));
        };
        let mut changed = stack.clone();
        changed.count = 1;
        contents
            .store(self.res.items(), &mut changed)
            .map_err(map_bundle_error)?;
        changed.data_mut().wire = Default::default();
        changed.tidy();
        Ok(Some((Some(out), changed)))
    }

    pub(in crate::game) fn item_bundle_metrics(
        &self,
        stack: &ItemStack,
        config: &mod_api::BundleConfig,
    ) -> Result<Option<mod_api::BundleMetrics>, mod_api::BundleReadError> {
        let Some(contents) = self.open_bundle_contents(stack, config)? else {
            return Ok(None);
        };
        Ok(Some(mod_api::BundleMetrics::new(
            contents.fullness_display(),
            contents.is_full(),
            contents
                .bar()
                .map(|(width, color)| mod_api::ItemBar { width, color }),
        )))
    }
}
