//! Type-bound declarations consumed by the game's default capability providers.
use super::*;
use crate::wire::{Reader, Wire, WireError, Writer};

/// A registered item's dynamic slot count. The item type is bound at registration; this
/// callback runs only for an actual runtime lookup, never to infer whether it is registered.
pub trait ItemContainerProvider: Send + Sync {
    /// The item's slot count now, or none to let the next registration answer.
    fn slots(&self, host: &dyn Host) -> Option<u32>;
}

crate::wire::wire_handlers::handler!(dyn ItemContainerProvider, "ItemContainerProvider");

impl<F: Fn(&dyn Host) -> Option<u32> + Send + Sync> ItemContainerProvider for F {
    fn slots(&self, host: &dyn Host) -> Option<u32> {
        self(host)
    }
}

impl dyn Registrar + '_ {
    /// Register the dynamic default item-container provider for this item type.
    pub fn item_container(
        &mut self,
        item: &crate::ItemKey,
        provider: impl ItemContainerProvider + 'static,
    ) {
        self.register_item_container(item, Arc::new(provider));
    }
}

/// Explicit domains of the game's default item, fluid and energy providers.
pub trait DefaultCapabilitiesRegistrar {
    /// Declare this mod block's item slots and optional menu. Vanilla blocks must use
    /// `block_capability` instead of replacing the game's block entity ownership.
    /// Containers with more than [`crate::ModContainer::MAX_SLOTS`] (256) slots are refused
    /// because the saved block-entity item format is byte-indexed; a provider with 0..=256 slots
    /// is registered and the normal game table builder validates slot indices and faces.
    fn block_container(&mut self, block: &crate::BlockKey, container: crate::ModContainer);
    /// Declare this block's fluid tanks and each tank's fluid filter, validated by the normal
    /// game table builder.
    fn block_fluids(&mut self, block: &crate::BlockKey, fluids: crate::ModFluidTanks);
    /// Declare this block's energy buffer, validated by the normal game table builder.
    fn block_energy(&mut self, block: &crate::BlockKey, energy: crate::ModEnergyBuffer);
    /// Keep this mod block's container stacks when its block entity goes: they don't scatter
    /// (`Containers.dropContents`) as a vanilla container's do, as a Java block entity that isn't
    /// a `Container` keeps them (Mekanism's machines carry theirs in their item through the loot's
    /// `copy_components`). The mod carries them itself, from the entity's saved `Items` in
    /// `block_drops`; a removal that drops nothing (a command, a replacing write) loses them, as
    /// in vanilla. Parts still add their own stacks through `pre_remove_side_effects`.
    fn block_container_keeps_contents(&mut self, block: &crate::BlockKey);
    /// Turn the faces of this mod block's item slots ([`Self::block_container`]) with its
    /// block-state property `property` (`facing`, `horizontal_facing`, a mod's own
    /// direction-valued property). The declaration's faces are then written for the block facing
    /// north, the reference blockstate model rotations use, and each state reads them turned as
    /// its model would be: `east`, `south` and `west` by `y` 90, 180 and 270, `up` and `down` by
    /// `x` 270 and 90 (vanilla's observer). Without it, or for a property the block's states
    /// don't all have or with a value that isn't a direction (with a warning), the faces are fixed
    /// to the world. It is for the container this mod declared last before, or declares first
    /// after, and counts while the block has that one. Other storage of the block has its own:
    /// [`Self::block_energy_facing`], and `facing` of `ModFluidTanks`.
    fn block_container_facing(&mut self, block: &crate::BlockKey, property: &str);
    /// Turn the faces of this mod block's energy buffer ([`Self::block_energy`]) with its
    /// block-state property `property`, as [`Self::block_container_facing`] does its item slots.
    fn block_energy_facing(&mut self, block: &crate::BlockKey, property: &str);
    /// Register the type-bound callback used by `item_container`.
    fn register_item_container(
        &mut self,
        item: &crate::ItemKey,
        provider: Arc<dyn ItemContainerProvider>,
    );
}

/// Default-provider operations available to both native and portable hosts.
// hidden: the game reads the installed default providers through it; mods declare them through the registrar.
#[doc(hidden)]
pub trait DefaultCapabilitiesCapabilityProviders {
    /// First enabled declaration of this block's item container.
    fn block_container(&self, block: &str) -> Option<crate::ModContainer>;
    /// First enabled declaration of this block's fluid tanks.
    fn block_fluids(&self, block: &str) -> Option<crate::ModFluidTanks>;
    /// First enabled declaration of this block's energy buffer.
    fn block_energy(&self, block: &str) -> Option<crate::ModEnergyBuffer>;
    /// Whether an enabled mod keeps this block's container stacks when its block entity goes.
    fn block_container_keeps_contents(&self, block: &str) -> bool;
    /// The property this block's item slot faces turn with, named for the
    /// [`Self::block_container`] it has.
    fn block_container_facing(&self, block: &str) -> Option<String>;
    /// The property this block's energy faces turn with, named for the [`Self::block_energy`] it
    /// has.
    fn block_energy_facing(&self, block: &str) -> Option<String>;
    /// Registered item callbacks in registration order, without a global mod scan.
    fn item_container_provider(
        &self,
        item: &str,
        index: &mut u32,
    ) -> Option<Arc<dyn ItemContainerProvider>>;
}

impl DefaultCapabilitiesCapabilityProviders for InstalledProviders {
    fn block_container(&self, block: &str) -> Option<crate::ModContainer> {
        first_enabled(installed()?.keys.default_block_containers.get(block)?)
    }
    fn block_fluids(&self, block: &str) -> Option<crate::ModFluidTanks> {
        first_enabled(installed()?.keys.default_block_fluids.get(block)?)
    }
    fn block_energy(&self, block: &str) -> Option<crate::ModEnergyBuffer> {
        first_enabled(installed()?.keys.default_block_energy.get(block)?)
    }
    fn block_container_keeps_contents(&self, block: &str) -> bool {
        installed()
            .as_ref()
            .and_then(|installed| installed.keys.kept_block_containers.get(block))
            .is_some_and(|mods| first_enabled(mods).is_some())
    }
    fn block_container_facing(&self, block: &str) -> Option<String> {
        let keys = &installed()?.keys;
        facing_of(
            keys.default_block_containers.get(block),
            keys.block_container_facings.get(block)?,
        )
    }
    fn block_energy_facing(&self, block: &str) -> Option<String> {
        let keys = &installed()?.keys;
        facing_of(
            keys.default_block_energy.get(block),
            keys.block_energy_facings.get(block)?,
        )
    }
    fn item_container_provider(
        &self,
        item: &str,
        index: &mut u32,
    ) -> Option<Arc<dyn ItemContainerProvider>> {
        let table = installed()?;
        let providers = table.keys.default_item_containers.get(item)?;
        while (*index as usize) < providers.len() {
            let at = *index as usize;
            *index += 1;
            let (mod_index, provider) = &providers[at];
            if crate::mod_index_on(*mod_index) {
                return Some(provider.clone());
            }
        }
        None
    }
}

/// Which of a block's declarations a property was named for, or none if its mod had none yet, and
/// the block-state property its faces turn with.
pub(crate) type StorageFacing = (Option<usize>, String);

/// The property named for the first enabled one of `storages`, if any: one named for another
/// declaration was written for that one's faces. A block whose storage no mod declared here (a
/// content pack's) takes the first enabled mod's.
fn facing_of<T>(
    storages: Option<&Vec<(usize, T)>>,
    facings: &[(usize, StorageFacing)],
) -> Option<String> {
    let first = storages
        .into_iter()
        .flatten()
        .enumerate()
        .find(|(_, (mod_index, _))| crate::mod_index_on(*mod_index));
    facings
        .iter()
        .find(|(mod_index, (named_for, _))| match first {
            Some((at, (owner, _))) => {
                mod_index == owner && named_for.is_none_or(|storage| storage == at)
            }
            None => crate::mod_index_on(*mod_index),
        })
        .map(|(_, (_, property))| property.clone())
}

fn first_enabled<T: Clone>(declarations: &[(usize, T)]) -> Option<T> {
    declarations
        .iter()
        .find(|(index, _)| crate::mod_index_on(*index))
        .map(|(_, declaration)| declaration.clone())
}
