//! Owned item values. Registry-dependent validation belongs to the game's write boundary.
use crate::ItemKey;
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_core::provenance::StackId;
use std::num::NonZeroU32;
use std::sync::Arc;

/// A typed descriptor for one component in an item's component patch.
/// Implementations own the conversion between their value and Minecraft NBT.
pub trait Component {
    /// The value returned by this descriptor.
    type Value;
    /// Canonical component name, including its namespace.
    fn id(&self) -> &str;
    /// Decode a component value, refusing an incompatible NBT representation.
    fn decode(&self, value: &Tag) -> Option<Self::Value>;
    /// Encode a component value.
    fn encode(&self, value: Self::Value) -> Tag;
}

/// An owned component patch, independent of the engine's component representation.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Components {
    patch: Compound,
}

impl Components {
    /// Borrow the raw component patch at an NBT boundary.
    pub fn as_nbt(&self) -> &Compound {
        &self.patch
    }
}
impl From<Compound> for Components {
    fn from(patch: Compound) -> Self {
        Self { patch }
    }
}
impl From<&Components> for Compound {
    fn from(value: &Components) -> Self {
        value.patch.clone()
    }
}

/// A nonempty, owned item value. Maxima are checked when the game accepts a write,
/// not by this record: item definitions and effective component overrides belong to the game.
/// The component patch is shared copy-on-write: `Clone` counts a reference instead of
/// copying it, the first write through a shared stack copies the patch once, and equality
/// of two stacks that still share it is a pointer comparison. An absent patch allocates nothing.
///
/// An untouched mutable stack hook argument retains its engine value without
/// write validation, even when the engine value exceeds effective maxima. Equality
/// with the snapshot passed to the listener determines whether it changed; a changed
/// argument is validated in full before committing any hook outputs.
/// A refused hook output retains its captured engine value. The clicked-slot bridge also
/// stages the slot, cursor and cancellation flags together. Independent host effects,
/// including storage writes, commands and messages, are not undone by output validation.
// no wire: decoding rejects zero counts through new and validates component patches through set_components; damage is applied through set_damage.
#[derive(Clone)]
#[non_exhaustive]
pub struct ItemStack {
    item: ItemKey,
    count: NonZeroU32,
    damage: Option<u32>,
    components: Option<Arc<Components>>,
    origin: StackId,
    nested: Vec<StackId>,
    flagged: bool,
    bundle_selected: i32,
}

impl PartialEq for ItemStack {
    fn eq(&self, other: &Self) -> bool {
        self.same_item(other) && self.count == other.count && self.same_components(other)
    }
}

impl Eq for ItemStack {}

impl std::fmt::Debug for ItemStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut stack = f.debug_struct("ItemStack");
        stack
            .field("item", &self.item)
            .field("count", &self.count)
            .field("damage", &self.damage)
            .field("components", &self.components);
        if self.origin.is_tracked() {
            stack.field("origin", &self.origin);
        }
        stack.finish()
    }
}

/// A stack operation could not represent the requested count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum StackError {
    /// Empty stacks are represented by `None`, not by a zero-count item.
    Empty,
    /// Adding items would overflow the record's count.
    CountOverflow,
    /// Damage must be a nonnegative integer representable by u32.
    InvalidDamage,
    /// A patch and the damage field (or a patch value and removal) disagree.
    ConflictingDamage,
}
impl std::fmt::Display for StackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("an item stack must be nonempty"),
            Self::CountOverflow => f.write_str("item stack count overflow"),
            Self::InvalidDamage => f.write_str("invalid item damage"),
            Self::ConflictingDamage => f.write_str("conflicting item damage"),
        }
    }
}
impl std::error::Error for StackError {}

/// Why the game refused to accept an owned stack at a write boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum StackWriteError {
    /// A text field failed component conversion before this write.
    Text(crate::text::TextFormError),
    /// The host has no game backend for this operation.
    Unavailable,
    /// The process-local key is not present in this game's item registry.
    UnknownItem,
    /// The count is above the effective stack limit.
    CountExceeded {
        /// Effective maximum, including component overrides.
        maximum: u32,
    },
    /// The damage is above the effective durability limit.
    DamageExceeded {
        /// Effective maximum, including component overrides.
        maximum: u32,
    },
    /// A maximum is malformed or negative, or a stack limit lies outside 1..=99.
    InvalidMaximum,
    /// An engine result contained a zero-count stack instead of an empty slot.
    EmptyEngineStack,
    /// An engine snapshot's component patch was malformed or conflicted with its damage.
    InvalidComponents {
        /// The record-level normalization refusal.
        reason: StackError,
    },
    /// A consume or death-protection component could not decode its opaque effect payload.
    InvalidEffectPayload,
    /// A stack carries both maximum durability and a stack limit above one.
    StackableDamageable,
}

impl From<crate::text::TextFormError> for StackWriteError {
    fn from(error: crate::text::TextFormError) -> Self {
        Self::Text(error)
    }
}

impl crate::NoBackend for StackWriteError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// Why [`ItemsClientHost::give_stack`](crate::prelude::ItemsClientHost::give_stack) did not give
/// the stack.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CreativeGiveError {
    /// The client is not in a world, world resources are not loaded, or no host backend is present.
    Unavailable,
    /// The local player is not in creative mode.
    NotCreative,
    /// The stack was refused at the game's item conversion boundary.
    Stack(StackWriteError),
}

impl From<StackWriteError> for CreativeGiveError {
    fn from(error: StackWriteError) -> Self {
        Self::Stack(error)
    }
}

impl crate::NoBackend for CreativeGiveError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl std::fmt::Display for CreativeGiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("creative give is unavailable: not in a loaded world"),
            Self::NotCreative => f.write_str("creative give requires creative mode"),
            Self::Stack(error) => write!(
                f,
                "the stack was refused at the item conversion boundary: {error:?}"
            ),
        }
    }
}
impl std::error::Error for CreativeGiveError {}

/// Why encoding or decoding an [`ItemStack`] as vanilla JSON failed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ItemJsonError {
    /// No active world or item registry is available for this operation.
    Unavailable,
    /// The input text is not syntactically valid JSON (or exceeds the codec's size/depth bound).
    InvalidJson {
        /// Diagnostic reason for the JSON syntax failure.
        reason: String,
    },
    /// A specific JSON field failed decoding or validation.
    InvalidField {
        /// Failing field path (for example `"id"`, `"count"`, or `"components.minecraft:damage"`).
        field: String,
        /// Diagnostic reason for the field failure.
        reason: String,
    },
    /// The JSON value or stack is invalid outside a single named field.
    InvalidValue {
        /// Diagnostic reason for the failure.
        reason: String,
    },
}

impl ItemJsonError {
    /// The failing field path when this error points to a specific field.
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::InvalidField { field, .. } => Some(field.as_str()),
            _ => None,
        }
    }
}

impl std::fmt::Display for ItemJsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("item JSON codec is unavailable outside a world"),
            Self::InvalidJson { reason } => write!(f, "invalid JSON: {reason}"),
            Self::InvalidField { field, reason } => {
                write!(f, "invalid field '{field}': {reason}")
            }
            Self::InvalidValue { reason } => write!(f, "invalid value: {reason}"),
        }
    }
}

impl std::error::Error for ItemJsonError {}

impl crate::NoBackend for ItemJsonError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl From<StackWriteError> for ItemJsonError {
    fn from(error: StackWriteError) -> Self {
        match error {
            StackWriteError::Unavailable => Self::Unavailable,
            StackWriteError::UnknownItem => Self::InvalidField {
                field: "id".to_owned(),
                reason: "unknown item".to_owned(),
            },
            StackWriteError::CountExceeded { maximum } => Self::InvalidField {
                field: "count".to_owned(),
                reason: format!("count exceeds maximum {maximum}"),
            },
            StackWriteError::DamageExceeded { maximum } => Self::InvalidField {
                field: "components.minecraft:damage".to_owned(),
                reason: format!("damage exceeds maximum {maximum}"),
            },
            StackWriteError::InvalidComponents { reason } => Self::InvalidField {
                field: "components".to_owned(),
                reason: reason.to_string(),
            },
            other => Self::InvalidValue {
                reason: format!("{other:?}"),
            },
        }
    }
}

/// The two nonempty portions of a consuming split. Either portion can be absent.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StackSplit {
    /// Up to the requested number of items.
    pub taken: Option<ItemStack>,
    /// Items left after taking that portion.
    pub remainder: Option<ItemStack>,
}

/// The most lore lines the item packet reader takes.
const MAX_LORE_LINES: usize = 256;
/// The most entries of a container or bundle `contained_stacks` reads.
const MAX_CONTAINED: usize = 256;
/// How deep `nesting_depth` looks, and how many stacks it visits.
const MAX_NESTING: u32 = 64;
const MAX_NESTING_VISITS: usize = 65_536;

impl ItemStack {
    /// Construct a nonempty stack. Registry maxima are validated by the game on writes.
    pub fn new(item: ItemKey, count: u32) -> Option<Self> {
        Some(Self {
            item,
            count: NonZeroU32::new(count)?,
            damage: None,
            components: None,
            origin: StackId::NONE,
            nested: Vec::new(),
            flagged: false,
            bundle_selected: -1,
        })
    }
    /// Construct a single item without a component patch.
    pub fn of(item: ItemKey) -> Self {
        Self {
            item,
            count: NonZeroU32::MIN,
            damage: None,
            components: None,
            origin: StackId::NONE,
            nested: Vec::new(),
            flagged: false,
            bundle_selected: -1,
        }
    }
    pub(crate) fn origin(&self) -> StackId {
        self.origin
    }

    /// The runtime bundle selection index; -1 means none. Carried
    /// separately from the component patch, as vanilla carries it on the
    /// stack snapshot rather than in saved components.
    pub fn bundle_selected(&self) -> i32 {
        self.bundle_selected
    }
    /// Set the runtime bundle selection index.
    pub fn set_bundle_selected(&mut self, selected: i32) {
        self.bundle_selected = selected;
    }

    pub(crate) fn set_origin(&mut self, origin: StackId) {
        self.origin = origin;
    }

    pub(crate) fn nested(&self) -> &[StackId] {
        &self.nested
    }

    pub(crate) fn set_nested(&mut self, nested: Vec<StackId>) {
        self.nested = nested;
    }

    pub(crate) fn set_flagged(&mut self, flagged: bool) {
        self.flagged = flagged;
    }

    /// Whether the server is holding this stack or an item inside it in quarantine.
    pub fn provenance_flagged(&self) -> bool {
        self.flagged
    }

    /// The process-local identity of this item.
    pub fn item(&self) -> ItemKey {
        self.item
    }
    /// The nonzero item count.
    pub fn count(&self) -> u32 {
        self.count.get()
    }
    /// Change the count without consulting the game. A refusal leaves the value unchanged.
    pub fn set_count(&mut self, count: u32) -> Result<(), StackError> {
        self.count = NonZeroU32::new(count).ok_or(StackError::Empty)?;
        Ok(())
    }
    /// Stored damage, or zero when no numeric damage override is present.
    /// A plain stack inherits its item's default. Some(0) is an explicit present zero;
    /// [`Self::clear_damage`] records removal of the default component instead.
    pub fn damage(&self) -> u32 {
        self.damage.unwrap_or(0)
    }
    /// The numeric damage override: None inherits the prototype unless the patch
    /// contains an explicit removal; Some(0) is a present zero-damage component.
    pub fn damage_component(&self) -> Option<u32> {
        self.damage
    }
    /// Set damage. The game checks the effective maximum when accepting this value.
    pub fn set_damage(&mut self, damage: u32) {
        self.damage = Some(damage);
        self.remove_patch_entries(&[JavaString::from("!minecraft:damage")]);
    }
    /// Remove the effective damage component, including an inherited default.
    /// The patch stores a real NBT removal, never a second numeric damage value.
    pub fn clear_damage(&mut self) {
        self.remove_component_value("minecraft:damage", true);
    }
    /// Whether a nonzero numeric damage override is stored on the stack.
    pub fn is_damaged(&self) -> bool {
        self.damage.is_some_and(|damage| damage != 0)
    }
    /// Side: server.
    /// Wear this stack through the game's own durability logic, as vanilla's
    /// `ItemStack.hurtAndBreak(amount, level, player, onBreak)` does for a stack
    /// nobody wears (one passed by value in a hook, or held in a container or block entity):
    ///
    /// - enchantments' durability effects apply (`EnchantmentHelper.processDurabilityChange`,
    ///   such as Unbreaking), drawing from `level`'s random source;
    /// - a non-damageable or unbreakable item is returned unchanged;
    /// - reaching max damage breaks one item away, returning `Ok(None)` when the last item breaks;
    /// - when `player` is `Some`, the player must be live and in `level`: a creative player
    ///   (infinite materials) takes no wear, and the item durability advancement trigger fires
    ///   for them;
    /// - any `ItemPart::damage_item` listener runs during the wear.
    ///
    /// Returns the updated stack (or `None` if the last item broke); the caller is responsible
    /// for writing it back where it lives.
    /// Refused with [`StackWriteError::Unavailable`] on a client, for a stale level or one other
    /// than the level in place, or for a `player` who is unavailable or in another level.
    pub fn hurt_and_break(
        &self,
        host: &mut dyn crate::ServerHost,
        level: crate::LevelRef,
        amount: i32,
        player: Option<crate::PlayerRef>,
    ) -> Result<Option<Self>, StackWriteError> {
        let backend = crate::backend_mut_of(host).ok_or(StackWriteError::Unavailable)?;
        backend.item_stack_hurt_and_break(self, level, amount, player)
    }
    /// Add items. Overflow leaves the stack unchanged; registry maxima are checked on writes.
    pub fn grow(&mut self, count: u32) -> Result<(), StackError> {
        let count = self
            .count()
            .checked_add(count)
            .ok_or(StackError::CountOverflow)?;
        self.set_count(count)
    }
    /// Remove items, consuming the value so removing everything needs no empty sentinel.
    pub fn shrink(mut self, count: u32) -> Option<Self> {
        self.count = NonZeroU32::new(self.count().saturating_sub(count))?;
        Some(self)
    }
    /// Take up to `count` items. A full split moves the patch without cloning it.
    pub fn split(mut self, count: u32) -> StackSplit {
        if count == 0 {
            return StackSplit {
                taken: None,
                remainder: Some(self),
            };
        }
        if count >= self.count() {
            return StackSplit {
                taken: Some(self),
                remainder: None,
            };
        }
        let mut taken = self.clone();
        taken.count = NonZeroU32::new(count).expect("partial split is nonzero");
        self.count = NonZeroU32::new(self.count() - count).expect("partial split leaves items");
        StackSplit {
            taken: Some(taken),
            remainder: Some(self),
        }
    }
    /// Compare item identities, independent of count and components.
    pub fn same_item(&self, other: &Self) -> bool {
        self.item == other.item
    }
    /// Compare component patches and damage, independent of count and item identity.
    pub fn same_components(&self, other: &Self) -> bool {
        self.damage == other.damage && self.components == other.components
    }
    /// Whether these values have the same item and component patch.
    /// Capacity is a registry-dependent write-boundary check, not a promise of this predicate.
    pub fn is_stackable_with(&self, other: &Self) -> bool {
        self.same_item(other) && self.same_components(other)
    }
    /// Read a component with its typed descriptor.
    pub fn get<C: Component>(&self, component: &C) -> Option<C::Value> {
        if component.id() == "minecraft:damage" {
            return self
                .damage
                .and_then(|damage| component.decode(&unsigned_tag(damage)));
        }
        component.decode(
            self.components
                .as_ref()?
                .patch
                .get(&JavaString::from(component.id()))?,
        )
    }
    /// Replace a component value. Only stacks with a patch allocate component storage.
    pub fn set<C: Component>(&mut self, component: &C, value: C::Value) -> Result<(), StackError> {
        self.set_component_value(component.id(), component.encode(value))
    }
    pub(crate) fn set_component_value(&mut self, id: &str, value: Tag) -> Result<(), StackError> {
        if id == "minecraft:damage" {
            self.set_damage(damage_value(&value)?);
            return Ok(());
        }
        if id == "!minecraft:damage" {
            if !matches!(&value, Tag::Compound(value) if value.is_empty()) {
                return Err(StackError::InvalidDamage);
            }
            if self.damage.is_some() {
                return Err(StackError::ConflictingDamage);
            }
        }
        if nested_component(id) && self.component_value(id) != Some(&value) {
            self.nested.clear();
        }
        let patch = &mut Arc::make_mut(self.components.get_or_insert_default()).patch;
        patch.remove(&JavaString::from(format!("!{id}").as_str()));
        patch.insert(JavaString::from(id), value);
        Ok(())
    }
    /// Remove an override, releasing the patch allocation when its last entry is removed.
    pub fn remove<C: Component>(&mut self, component: &C) {
        self.remove_component_value(component.id(), false);
    }
    pub(crate) fn remove_component_value(&mut self, id: &str, removal: bool) {
        if id == "minecraft:damage" {
            self.damage = None;
        }
        if nested_component(id) && self.component_value(id).is_some() {
            self.nested.clear();
        }
        let removed = JavaString::from(format!("!{id}").as_str());
        if removal {
            let patch = &mut Arc::make_mut(self.components.get_or_insert_default()).patch;
            patch.remove(&JavaString::from(id));
            patch.insert(removed, Tag::Compound(Compound::new()));
            return;
        }
        self.remove_patch_entries(&[JavaString::from(id), removed]);
    }
    /// Remove entries from an existing patch. A shared patch is copied only when one of
    /// the keys is present; the patch is released when its last entry is removed.
    fn remove_patch_entries(&mut self, keys: &[JavaString]) {
        let Some(components) = &mut self.components else {
            return;
        };
        if !keys.iter().any(|key| components.patch.contains_key(key)) {
            return;
        }
        let patch = &mut Arc::make_mut(components).patch;
        for key in keys {
            patch.remove(key);
        }
        if patch.is_empty() {
            self.components = None;
        }
    }
    /// The component patch, if this stack has overrides.
    pub fn components(&self) -> Option<&Components> {
        self.components.as_deref()
    }
    /// `ItemStack.applyComponents`: merge a patch without discarding other overrides.
    /// Incoming values replace removals and incoming removals replace values. If both
    /// are supplied for one component, removal wins (conflicting damage is refused).
    /// Damage is normalized before any write; a malformed patch leaves this stack unchanged.
    pub fn apply_components(&mut self, patch: &Compound) -> Result<(), StackError> {
        let damage = patch_damage(patch)?;
        for (id, value) in patch {
            let id = id.to_string_lossy();
            if id == "minecraft:damage" {
                continue;
            }
            if let Some(id) = id.strip_prefix('!') {
                self.remove_component_value(id, true);
            } else if !patch.contains_key(&JavaString::from(format!("!{id}").as_str())) {
                self.set_component_value(&id, value.clone())?;
            }
        }
        if let Some(damage) = damage {
            self.set_damage(damage);
        }
        Ok(())
    }
    /// Copy this component's own value or explicit removal from `other`, without
    /// consulting item defaults. If `other` inherits it, clear this stack's override too.
    /// An `id` that is not a namespaced component id (`Damage`, or a removal marker such as
    /// `!minecraft:damage`) changes nothing.
    pub fn copy_component_from(&mut self, other: &Self, id: &str) {
        if crate::ComponentId::new(id).is_none() {
            return;
        }
        if id == "minecraft:damage"
            && let Some(damage) = other.damage
        {
            self.set_damage(damage);
            return;
        }
        let patch = other.components().map(Components::as_nbt);
        let removed = JavaString::from(format!("!{id}").as_str());
        if patch.is_some_and(|patch| patch.contains_key(&removed)) {
            self.remove_component_value(id, true);
        } else if let Some(value) = patch.and_then(|patch| patch.get(&JavaString::from(id))) {
            self.set_component_value(id, value.clone())
                .expect("stored component is normalized");
        } else {
            self.remove_component_value(id, false);
        }
    }
    /// Replace the component patch at an NBT conversion boundary.
    /// Damage is normalized into the scalar field. Malformed or conflicting values
    /// refuse the entire replacement and leave the stack unchanged.
    pub fn set_components(&mut self, mut patch: Compound) -> Result<(), StackError> {
        let damage = patch_damage(&patch)?;
        let removed = patch.contains_key(&JavaString::from("!minecraft:damage"));
        if damage.is_some_and(|value| self.damage.is_some_and(|damage| damage != value))
            || (removed && self.damage.is_some())
        {
            return Err(StackError::ConflictingDamage);
        }
        let next = damage.or(self.damage);
        patch.remove(&JavaString::from("minecraft:damage"));
        if !self.nested.is_empty()
            && ["minecraft:container", "minecraft:bundle_contents"]
                .into_iter()
                .any(|id| self.component_value(id) != patch.get(&JavaString::from(id)))
        {
            self.nested.clear();
        }
        self.damage = next;
        self.components = (!patch.is_empty()).then(|| Arc::new(Components::from(patch)));
        Ok(())
    }
    /// Decode the item NBT escape using this host's load-resolved item ids.
    /// Unknown ids, zero counts and malformed/conflicting damage return None.
    /// Effective maxima remain the game's write-boundary responsibility.
    pub fn from_nbt(host: &dyn crate::Host, value: &Compound) -> Option<Self> {
        let Tag::String(id) = value.get(&JavaString::from("id"))? else {
            return None;
        };
        let id = crate::Identifier::parse(&id.to_string_lossy()).ok()?;
        let item = host.item_key(&id)?;
        let count = match value.get(&JavaString::from("count")) {
            None => 1,
            Some(value) => damage_value(value).ok()?,
        };
        let mut stack = Self::new(item, count)?;
        match value.get(&JavaString::from("components")) {
            Some(Tag::Compound(patch)) => stack.set_components(patch.clone()).ok()?,
            None => {}
            _ => return None,
        }
        Some(stack)
    }
    /// Decode native mod storage, preserving provenance from `to_saved_nbt`.
    /// Vanilla item compounds remain readable and have no tracked identity.
    pub fn from_saved_nbt(host: &dyn crate::Host, value: &Compound) -> Option<Self> {
        let mut stack = Self::from_nbt(host, value)?;
        let key = JavaString::from("horizon:provenance");
        let binding = JavaString::from("horizon:provenance_binding");
        if let Some(Tag::LongArray(ids)) = value.get(&key)
            && let Some((&own, nested)) = ids.split_first()
        {
            let mut seen = std::collections::HashSet::new();
            let valid = ids
                .iter()
                .all(|&id| id == 0 || StackId::from_raw(id as u64).seq() != 0 && seen.insert(id));
            if valid {
                // Ignore unbound nested IDs from the undeployed pre-2C sidecar.
                stack.origin = StackId::from_raw(own as u64);
                if !nested.is_empty()
                    && saved_child_binding(value)
                        .as_ref()
                        .is_some_and(|expected| value.get(&binding) == Some(expected))
                {
                    stack.nested = nested
                        .iter()
                        .map(|&id| StackId::from_raw(id as u64))
                        .collect();
                }
            }
        }
        Some(stack)
    }

    /// Sets the stack's shown name and lore (`minecraft:custom_name`, `minecraft:lore`), as
    /// Bukkit's `ItemMeta.displayName` and `lore` do: None removes the name, an empty `lore`
    /// removes the lore. The texts become component NBT through the host
    /// (`TextHost::text_to_nbt`); vanilla draws a custom name in italics unless its style says
    /// `italic: false`. Nothing changes when a text is refused, or when `lore` has more than 256
    /// lines (`Malformed`: the item packet reader takes at most 256). Clearing the name or the lore
    /// records a removal when the item's prototype supplies that component, so its default does not
    /// come back.
    pub fn set_display(
        &mut self,
        host: &dyn crate::Host,
        name: Option<&crate::Text>,
        lore: &[crate::Text],
    ) -> Result<(), crate::TextFormError> {
        if lore.len() > MAX_LORE_LINES {
            return Err(crate::TextFormError::Malformed);
        }
        let name = name.map(|name| host.text_to_nbt(name)).transpose()?;
        let lore = lore
            .iter()
            .map(|line| host.text_to_nbt(line))
            .collect::<Result<Vec<_>, _>>()?;
        match name {
            Some(name) => {
                let _ = self.set_component_value("minecraft:custom_name", name);
            }
            None => {
                let default = host.item_default_component(self.item, "minecraft:custom_name");
                self.remove_component_value("minecraft:custom_name", default.is_some());
            }
        }
        if lore.is_empty() {
            let default = host.item_default_component(self.item, "minecraft:lore");
            self.remove_component_value("minecraft:lore", default.is_some());
        } else {
            let _ = self.set_component_value("minecraft:lore", Tag::List(lore));
        }
        Ok(())
    }
    /// The stack's shown name (`minecraft:custom_name`, Bukkit's `ItemMeta.displayName`), as
    /// `set_display` writes it, or None when the stack has none of its own, the name is not
    /// one text component, or the host refuses to read it. An item's prototype name
    /// (`item_default_component`) is not the stack's own.
    pub fn display_name(&self, host: &dyn crate::Host) -> Option<crate::Text> {
        let name = self.component_value("minecraft:custom_name")?;
        host.text_from_nbt(name).ok().flatten()
    }
    /// `display_name` as plain characters (`Text::plain`, no styling): what a mod compares a
    /// custom name against, as Paper's `PlainTextComponentSerializer` over
    /// `ItemMeta.displayName()`. None when `display_name` is.
    pub fn display_name_plain(&self, host: &dyn crate::Host) -> Option<String> {
        self.display_name(host).map(|name| name.plain())
    }
    /// The stack's lore lines (`minecraft:lore`, `ItemMeta.lore`), top first, as `set_display`
    /// writes them. A line that is not one text component is left out; a stack with no lore
    /// of its own has none.
    pub fn lore(&self, host: &dyn crate::Host) -> Vec<crate::Text> {
        let Some(Tag::List(lines)) = self.component_value("minecraft:lore") else {
            return Vec::new();
        };
        lines
            .iter()
            .take(MAX_LORE_LINES)
            .filter_map(|line| host.text_from_nbt(line).ok().flatten())
            .collect()
    }
    /// `ItemStack.getUseAnimation`: the animation played while using this stack
    /// (`Bow`, `Eat`, `Drink`, `Block`, `Spear`, ...), including its consumable,
    /// shield and kinetic data and any `ItemPart::use_animation` override.
    /// Returns [`crate::UseAnimation::None`] for an unknown item or a host
    /// without an engine backend.
    pub fn use_animation(&self, host: &dyn crate::Host) -> crate::UseAnimation {
        crate::backend::backend_of(host)
            .and_then(|backend| backend.item_stack_use_animation(self))
            .unwrap_or(crate::UseAnimation::None)
    }
    /// The decimal numbers of the stack's `minecraft:custom_model_data` (its `floats`; the first
    /// is Bukkit's `getCustomModelData`), empty when it has none of its own.
    pub fn custom_model_data_floats(&self) -> Vec<f32> {
        let Some(Tag::Compound(data)) = self.component_value("minecraft:custom_model_data") else {
            return Vec::new();
        };
        let Some(Tag::List(floats)) = data.get(&JavaString::from("floats")) else {
            return Vec::new();
        };
        floats
            .iter()
            .filter_map(|tag| match tag {
                // Vanilla's float codec takes any numeric tag.
                Tag::Byte(v) => Some(f32::from(*v)),
                Tag::Short(v) => Some(f32::from(*v)),
                Tag::Int(v) => Some(*v as f32),
                Tag::Long(v) => Some(*v as f32),
                Tag::Float(bits) => Some(f32::from_bits(*bits)),
                Tag::Double(bits) => Some(f64::from_bits(*bits) as f32),
                _ => None,
            })
            .collect()
    }
    /// The strings of the stack's `minecraft:custom_model_data` (its `strings`, which a resource
    /// pack's item model selects on), empty when it has none of its own.
    pub fn custom_model_data_strings(&self) -> Vec<String> {
        let Some(Tag::Compound(data)) = self.component_value("minecraft:custom_model_data") else {
            return Vec::new();
        };
        let Some(Tag::List(strings)) = data.get(&JavaString::from("strings")) else {
            return Vec::new();
        };
        strings
            .iter()
            .filter_map(|tag| match tag {
                Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            })
            .collect()
    }
    /// This stack's own value of component `id` as raw NBT, None when its patch has none (a prototype
    /// default is not read) or the patch removes it.
    fn component_value(&self, id: &str) -> Option<&Tag> {
        let patch = self.components()?.as_nbt();
        if patch.contains_key(&JavaString::from(format!("!{id}").as_str())) {
            return None;
        }
        patch.get(&JavaString::from(id))
    }
    /// The enchantments the stack carries itself (`minecraft:enchantments`, Bukkit's
    /// `ItemMeta.getEnchants`): each registry id with its level, in id order. A prototype's
    /// enchantments are not the stack's own, and an entry whose level is not a nonnegative
    /// integer is left out.
    pub fn enchantments(&self) -> Vec<(String, u32)> {
        self.enchantment_levels("minecraft:enchantments")
    }
    /// The enchantments an enchanted book stores (`minecraft:stored_enchantments`, Bukkit's
    /// `EnchantmentStorageMeta.getStoredEnchants`), read as [`ItemStack::enchantments`] reads them.
    pub fn stored_enchantments(&self) -> Vec<(String, u32)> {
        self.enchantment_levels("minecraft:stored_enchantments")
    }
    /// The `id: level` compound of an enchantment component, as (id, level) pairs.
    fn enchantment_levels(&self, id: &str) -> Vec<(String, u32)> {
        let Some(Tag::Compound(levels)) = self.component_value(id) else {
            return Vec::new();
        };
        levels
            .iter()
            .filter_map(|(key, level)| {
                // Vanilla's integer codec takes any integral tag; a negative level is refused.
                let level = match level {
                    Tag::Byte(v) => i64::from(*v),
                    Tag::Short(v) => i64::from(*v),
                    Tag::Int(v) => i64::from(*v),
                    Tag::Long(v) => *v,
                    _ => return None,
                };
                // The engine's level codec takes 1 to 255 and drops a level outside it.
                u32::try_from(level)
                    .ok()
                    .filter(|level| (1..=255).contains(level))
                    .map(|level| (key.to_string_lossy(), level))
            })
            .collect()
    }

    /// Force the enchantment glint on or off (`minecraft:enchantment_glint_override`, Bukkit's
    /// `ItemMeta.setEnchantmentGlintOverride`); `None` returns the stack to the item's own rule.
    /// Clearing records a removal when the item's prototype sets the component, so its default does
    /// not come back.
    pub fn set_glint_override(&mut self, host: &dyn crate::Host, glint: Option<bool>) {
        const ID: &str = "minecraft:enchantment_glint_override";
        match glint {
            Some(on) => {
                let _ = self.set_component_value(ID, Tag::Byte(i8::from(on)));
            }
            None => {
                let default = host.item_default_component(self.item, ID);
                self.remove_component_value(ID, default.is_some());
            }
        }
    }
    /// Hide or show the whole tooltip (`minecraft:tooltip_display.hide_tooltip`, Bukkit's
    /// `ItemMeta.setHideTooltip`). The other keys of the display, such as `hidden_components`, are kept.
    /// The stack's own display, else the item's prototype display, is the base; a display left with no
    /// key is removed, recording a removal when the prototype sets it.
    pub fn set_tooltip_hidden(&mut self, host: &dyn crate::Host, hidden: bool) {
        const ID: &str = "minecraft:tooltip_display";
        let own = self.component_value(ID).cloned();
        // An explicit removal of the display stays a removal: the prototype's display is not
        // the base then.
        let removed = self.components().is_some_and(|c| {
            c.as_nbt()
                .contains_key(&JavaString::from(format!("!{ID}").as_str()))
        });
        let base = own.or_else(|| {
            if removed {
                None
            } else {
                host.item_default_component(self.item, ID)
            }
        });
        let mut display = match base {
            Some(Tag::Compound(display)) => display,
            _ => Compound::new(),
        };
        if hidden {
            display.insert(JavaString::from("hide_tooltip"), Tag::Byte(1));
        } else {
            display.remove(&JavaString::from("hide_tooltip"));
        }
        if display.is_empty() {
            let default = host.item_default_component(self.item, ID);
            self.remove_component_value(ID, default.is_some());
        } else {
            let _ = self.set_component_value(ID, Tag::Compound(display));
        }
    }
    /// Dye the stack's colour (`minecraft:dyed_color`, Bukkit's `LeatherArmorMeta.setColor`): `Some(rgb)`
    /// sets the 24-bit colour (bits above 24 are dropped) as the component's plain int;
    /// `None` returns the stack to the item's own colour, recording a removal when the prototype sets it.
    pub fn set_leather_color(&mut self, host: &dyn crate::Host, rgb: Option<u32>) {
        const ID: &str = "minecraft:dyed_color";
        match rgb {
            Some(rgb) => {
                // The current codec: a bare int (`horizon-items` reads it with `rgb_color_from_tag`).
                let _ = self.set_component_value(ID, Tag::Int((rgb & 0x00FF_FFFF) as i32));
            }
            None => {
                let default = host.item_default_component(self.item, ID);
                self.remove_component_value(ID, default.is_some());
            }
        }
    }

    /// The stacks inside this stack, one level down: its `minecraft:container` (a shulker box, a
    /// chest or barrel item) in the order stored, then its `minecraft:bundle_contents` (a bundle).
    /// Read from the stack's own components, as `from_nbt` reads an item: an entry whose item the
    /// host does not know, whose count is zero or that is malformed is left out, and at most
    /// 256 entries of each are read. Empty for a stack with neither component. Call it again on
    /// a result to go further down, or use `nesting_depth`.
    pub fn contained_stacks(&self, host: &dyn crate::Host) -> Vec<ItemStack> {
        let mut stacks = Vec::new();
        if let Some(Tag::List(entries)) = self.component_value("minecraft:container") {
            for entry in entries.iter().take(MAX_CONTAINED) {
                let Tag::Compound(entry) = entry else {
                    continue;
                };
                if let Some(Tag::Compound(item)) = entry.get(&JavaString::from("item"))
                    && let Some(stack) = Self::from_nbt(host, item)
                {
                    stacks.push(stack);
                }
            }
        }
        if let Some(Tag::List(entries)) = self.component_value("minecraft:bundle_contents") {
            for entry in entries.iter().take(MAX_CONTAINED) {
                if let Tag::Compound(item) = entry
                    && let Some(stack) = Self::from_nbt(host, item)
                {
                    stacks.push(stack);
                }
            }
        }
        stacks
    }
    /// How many containers deep this stack nests: 0 for a stack that holds no stack, 1 for a
    /// shulker box of plain items, 2 for one with a bundle inside, and so on. The walk stops at
    /// 64 levels and answers 64, so a hostile item cannot make it deep or slow; with at most
    /// 256 entries per level it also stops after 65,536 stacks in all.
    pub fn nesting_depth(&self, host: &dyn crate::Host) -> u32 {
        let mut budget = MAX_NESTING_VISITS;
        let patch = self.components().map(|patch| patch.as_nbt());
        Self::nesting_depth_within(host, patch, MAX_NESTING, &mut budget).min(MAX_NESTING)
    }
    /// The depth below the component patch `patch`, walking the borrowed NBT: no descendant is
    /// cloned, so a hostile deep item costs no copies of its payloads.
    fn nesting_depth_within(
        host: &dyn crate::Host,
        patch: Option<&Compound>,
        levels: u32,
        budget: &mut usize,
    ) -> u32 {
        let Some(patch) = patch else {
            return 0;
        };
        if levels == 0 {
            return 0;
        }
        let mut deepest = 0;
        for inner in Self::contained_patches(host, patch) {
            if *budget == 0 {
                return MAX_NESTING;
            }
            *budget -= 1;
            deepest = deepest.max(1 + Self::nesting_depth_within(host, inner, levels - 1, budget));
        }
        deepest
    }
    /// The component patches (None for an item with none) of the stacks `contained_stacks` would
    /// read from `patch`, in the same order, with the same filtering of entries `from_nbt` refuses.
    fn contained_patches<'a>(
        host: &dyn crate::Host,
        patch: &'a Compound,
    ) -> Vec<Option<&'a Compound>> {
        let own = |id: &str| {
            if patch.contains_key(&JavaString::from(format!("!{id}").as_str())) {
                return None;
            }
            patch.get(&JavaString::from(id))
        };
        let mut found = Vec::new();
        if let Some(Tag::List(entries)) = own("minecraft:container") {
            for entry in entries.iter().take(MAX_CONTAINED) {
                if let Tag::Compound(entry) = entry
                    && let Some(Tag::Compound(item)) = entry.get(&JavaString::from("item"))
                    && let Some(inner) = Self::readable_item(host, item)
                {
                    found.push(inner);
                }
            }
        }
        if let Some(Tag::List(entries)) = own("minecraft:bundle_contents") {
            for entry in entries.iter().take(MAX_CONTAINED) {
                if let Tag::Compound(item) = entry
                    && let Some(inner) = Self::readable_item(host, item)
                {
                    found.push(inner);
                }
            }
        }
        found
    }
    /// `from_nbt`'s checks on an item compound without building the stack: Some(its component
    /// patch) when it reads, None when `from_nbt` would refuse it.
    fn readable_item<'a>(
        host: &dyn crate::Host,
        item: &'a Compound,
    ) -> Option<Option<&'a Compound>> {
        let Tag::String(id) = item.get(&JavaString::from("id"))? else {
            return None;
        };
        let id = crate::Identifier::parse(&id.to_string_lossy()).ok()?;
        let key = host.item_key(&id)?;
        let count = match item.get(&JavaString::from("count")) {
            None => 1,
            Some(value) => damage_value(value).ok()?,
        };
        Self::new(key, count)?;
        match item.get(&JavaString::from("components")) {
            Some(Tag::Compound(patch)) => {
                patch_damage(patch).ok()?;
                Some(Some(patch))
            }
            None => Some(None),
            _ => None,
        }
    }
    /// Encode the item NBT escape using this host's canonical id, never a process-local key.
    /// Returns None when id metadata is unavailable. Only components present on the
    /// stack are written; effective defaults and maxima belong to the items host area.
    pub fn to_nbt(&self, host: &dyn crate::Host) -> Option<Compound> {
        let id = self.item.id(host);
        if id.is_empty() {
            return None;
        }
        let mut value = Compound::new();
        value.insert(JavaString::from("id"), Tag::String(id.as_str().into()));
        value.insert(JavaString::from("count"), unsigned_tag(self.count()));
        let mut patch = self
            .components()
            .map(|patch| patch.as_nbt().clone())
            .unwrap_or_default();
        if let Some(damage) = self.damage {
            patch.insert(JavaString::from("minecraft:damage"), unsigned_tag(damage));
        }
        if !patch.is_empty() {
            value.insert(JavaString::from("components"), Tag::Compound(patch));
        }
        Some(value)
    }

    /// Encode native mod storage with provenance. Use `to_nbt` for vanilla data.
    pub fn to_saved_nbt(&self, host: &dyn crate::Host) -> Option<Compound> {
        let mut value = self.to_nbt(host)?;
        if self.origin.is_tracked() || self.nested.iter().any(|id| id.is_tracked()) {
            let ids = std::iter::once(self.origin)
                .chain(self.nested.iter().copied())
                .map(|id| id.raw() as i64)
                .collect();
            if !self.nested.is_empty()
                && let Some(binding) = saved_child_binding(&value)
            {
                value.insert(JavaString::from("horizon:provenance_binding"), binding);
            }
            value.insert(JavaString::from("horizon:provenance"), Tag::LongArray(ids));
        }
        Some(value)
    }
}

fn saved_child_binding(value: &Compound) -> Option<Tag> {
    let Tag::Compound(patch) = value.get(&JavaString::from("components"))? else {
        return None;
    };
    let children: Compound = ["minecraft:container", "minecraft:bundle_contents"]
        .into_iter()
        .filter_map(|key| {
            let key = JavaString::from(key);
            Some((key.clone(), patch.get(&key)?.clone()))
        })
        .collect();
    (!children.is_empty()).then_some(Tag::Compound(children))
}

fn nested_component(id: &str) -> bool {
    matches!(id, "minecraft:container" | "minecraft:bundle_contents")
}

pub(crate) fn unsigned_tag(value: u32) -> Tag {
    i32::try_from(value).map_or_else(|_| Tag::Long(i64::from(value)), Tag::Int)
}

fn damage_value(value: &Tag) -> Result<u32, StackError> {
    let value = match value {
        Tag::Byte(value) => i64::from(*value),
        Tag::Short(value) => i64::from(*value),
        Tag::Int(value) => i64::from(*value),
        Tag::Long(value) => *value,
        _ => return Err(StackError::InvalidDamage),
    };
    u32::try_from(value).map_err(|_| StackError::InvalidDamage)
}

/// Validate the raw damage entries before either a replacement or a merge mutates a stack.
fn patch_damage(patch: &Compound) -> Result<Option<u32>, StackError> {
    let damage = patch.get(&JavaString::from("minecraft:damage"));
    let removal = patch.get(&JavaString::from("!minecraft:damage"));
    if removal.is_some_and(|value| !matches!(value, Tag::Compound(value) if value.is_empty())) {
        return Err(StackError::InvalidDamage);
    }
    let damage = damage.map(damage_value).transpose()?;
    if damage.is_some() && removal.is_some() {
        return Err(StackError::ConflictingDamage);
    }
    Ok(damage)
}
#[cfg(test)]
mod tests {
    use super::*;

    include!("item_stack_damage_tests.rs");
    include!("item_stack_component_tests.rs");
    include!("item_stack_provenance_fuzz_tests.rs");

    include!("item_stack_tests.rs");
}
