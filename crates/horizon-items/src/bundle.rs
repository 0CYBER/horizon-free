//! `BundleContents.Mutable` and generalized custom bundle storage: what a bundle
//! or custom bundle-like container takes in and gives back, by vanilla `Fraction`
//! weight. The menus (`menu`, `lan::menu`) run `BundleItem`'s click overrides on it.
use crate::item_data::{BundleSelected, StackData};
use crate::items::{ItemStack, Items};
use horizon_core::nbt::Tag;
use horizon_world::bundle_weight::{ExcessiveWeight, Fraction};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::Arc;

fn one_sixteenth() -> Fraction {
    Fraction::new(1, 16).expect("1/16 fits i32")
}

/// `Mth.mulAndTruncate(Fraction, int)`: Java 32-bit wrapping `imul` then integer division.
fn mul_and_truncate(fraction: Fraction, factor: i32) -> i32 {
    fraction.numerator().wrapping_mul(factor) / fraction.denominator()
}

/// The sounds of `BundleItem` (`Entity.playSound` at the player): insert
/// and remove one at volume 0.8 and pitch `0.8 + random * 0.4`, a failed
/// insert at 1, 1; the drop of its contents is played at the player's block
/// like remove one.
pub const INSERT: &str = "minecraft:item.bundle.insert";
pub const INSERT_FAIL: &str = "minecraft:item.bundle.insert_fail";
pub const REMOVE_ONE: &str = "minecraft:item.bundle.remove_one";
pub const DROP_CONTENTS: &str = "minecraft:item.bundle.drop_contents";

/// Parameterization for bundle-like storage on a data component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleSpec<'a> {
    /// Component id holding the contents list (`minecraft:bundle_contents` or a custom component).
    pub component: &'a str,
    /// Whole-number multiplier of vanilla's single-stack (`1/1`) capacity; must be in `1..=i32::MAX`.
    pub capacity_multiplier: u32,
}

impl BundleSpec<'static> {
    /// Vanilla `minecraft:bundle_contents` with capacity `1/1`.
    pub const VANILLA: Self = Self {
        component: "minecraft:bundle_contents",
        capacity_multiplier: 1,
    };
}

impl<'a> BundleSpec<'a> {
    pub const fn new(component: &'a str, capacity_multiplier: u32) -> Self {
        Self {
            component,
            capacity_multiplier,
        }
    }

    pub fn capacity(self) -> Result<Fraction, ExcessiveWeight> {
        let multiplier = i32::try_from(self.capacity_multiplier).map_err(|_| ExcessiveWeight)?;
        if multiplier <= 0 {
            return Err(ExcessiveWeight);
        }
        Fraction::new(multiplier, 1)
    }

    fn is_vanilla_component(self) -> bool {
        self.component == BundleSpec::VANILLA.component
    }
}

/// Why reading or updating a custom bundle component failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomBundleError {
    /// The stack does not carry the configured bundle component.
    Missing,
    /// The component payload is not a valid list of registered item stacks,
    /// or a nested bundle component has a malformed payload.
    UnsupportedFormat,
    /// Weight arithmetic overflowed vanilla's `Fraction` bounds, or the
    /// capacity multiplier is outside `1..=i32::MAX`.
    Weight,
}

impl From<ExcessiveWeight> for CustomBundleError {
    fn from(_: ExcessiveWeight) -> Self {
        Self::Weight
    }
}

pub(crate) fn max_stack(items: &Items, stack: &ItemStack) -> u32 {
    let info = items.get(&stack.item);
    if !stack.carries_component(info, "minecraft:max_stack_size") {
        return 1;
    }
    stack
        .data()
        .and_then(|data| data.other("minecraft:max_stack_size"))
        .and_then(crate::properties::component_int)
        .unwrap_or_else(|| info.map_or(1, |item| item.max_stack as i32))
        .max(1) as u32
}

/// `BundleItem.playInsertSound` and `playRemoveOneSound`: volume 0.8, pitch
/// `0.8 + level.getRandom().nextFloat() * 0.4`; `playInsertFailSound` 1, 1 and
/// no draw.
pub fn sound_volume_pitch(sound: &str, next_float: impl FnOnce() -> f32) -> (f32, f32) {
    if sound == INSERT_FAIL {
        (1.0, 1.0)
    } else {
        (0.8, 0.8 + next_float() * 0.4)
    }
}

/// Whether the stack's item is a bundle (`BundleItem`): its prototype carries
/// the component.
fn is_bundle_item(items: &Items, stack: &ItemStack) -> bool {
    items.get(&stack.item).is_some_and(|i| i.bundle)
}

/// `stack.get(BUNDLE_CONTENTS)`: the prototype's empty contents unless a
/// `!minecraft:bundle_contents` patch removed them, or the stack's own.
fn contents_of<'a>(items: &Items, stack: &'a ItemStack) -> Option<&'a [ItemStack]> {
    let inside = stack.data().map_or(&[][..], |d| &d.bundle_contents[..]);
    stack
        .carries_component(items.get(&stack.item), "minecraft:bundle_contents")
        .then_some(inside)
}

/// `BundleItem.getNumberOfItemsToShow` reads the component even on other item types.
pub fn number_of_items_to_show(items: &Items, stack: &ItemStack) -> usize {
    contents_of(items, stack).map_or(0, |inside| shown_count(inside.len()))
}

fn shown_count(count: usize) -> usize {
    let available: usize = if count > 12 { 11 } else { 12 };
    let on_last_row = count % 4;
    let empty = if on_last_row == 0 { 0 } else { 4 - on_last_row };
    count.min(available.saturating_sub(empty))
}

/// Effective value of a custom component on `stack`, including item prototype defaults
/// and `!component` removals.
fn custom_component_tag<'a>(items: &'a Items, stack: &'a ItemStack, id: &str) -> Option<&'a Tag> {
    if let Some(data) = stack.data() {
        if data.other(&format!("!{id}")).is_some() {
            return None;
        }
        if let Some(value) = data.other(id) {
            return Some(value);
        }
    }
    items
        .get(&stack.item)
        .and_then(|item| item.custom_components.get(id))
}

/// Decode a custom bundle component's `Tag::List` of `ItemStack.CODEC` entries,
/// checking each decoded item against the item registry.
fn decode_custom_list(items: &Items, tag: &Tag) -> Result<Vec<ItemStack>, CustomBundleError> {
    let Tag::List(entries) = tag else {
        return Err(CustomBundleError::UnsupportedFormat);
    };
    let mut stacks = Vec::with_capacity(entries.len());
    for entry in entries {
        let stack = crate::item_nbt::item_from_persistent_nbt_in(entry, &items.component_defaults)
            .ok_or(CustomBundleError::UnsupportedFormat)?;
        if items.get(&stack.item).is_none() {
            return Err(CustomBundleError::UnsupportedFormat);
        }
        stacks.push(stack);
    }
    Ok(stacks)
}

/// Nested bundle contents on `stack` for weighting: checks the custom component first
/// (when `component != "minecraft:bundle_contents"`), then vanilla `minecraft:bundle_contents`.
fn nested_contents_of<'a>(
    items: &Items,
    stack: &'a ItemStack,
    component: &str,
) -> Result<Option<Cow<'a, [ItemStack]>>, CustomBundleError> {
    if component != BundleSpec::VANILLA.component
        && let Some(tag) = custom_component_tag(items, stack, component)
    {
        return Ok(Some(Cow::Owned(decode_custom_list(items, tag)?)));
    }
    Ok(contents_of(items, stack).map(Cow::Borrowed))
}

/// Single non-bundle item weight: non-empty `minecraft:bees` is 1, else `1 / max_stack`.
fn leaf_item_weight(items: &Items, stack: &ItemStack) -> Result<Fraction, CustomBundleError> {
    let bees = stack
        .data()
        .and_then(|d| d.other("minecraft:bees"))
        .is_some_and(|b| matches!(b, Tag::List(l) if !l.is_empty()));
    if bees {
        Ok(Fraction::ONE)
    } else {
        let max = i32::try_from(max_stack(items, stack)).map_err(|_| CustomBundleError::Weight)?;
        Ok(Fraction::new(1, max)?)
    }
}

/// Iterative `BundleContents.computeContentWeight` with no recursion depth cutoff,
/// preserving vanilla's exact evaluation order and checked `Fraction` arithmetic.
fn contents_weight_for(
    items: &Items,
    inside: &[ItemStack],
    component: &str,
) -> Result<Fraction, CustomBundleError> {
    // A parent can itself own a decoded list. Share its child's data instead
    // of storing references into another frame of the growing traversal stack.
    enum Backing<'a> {
        Borrowed(&'a [ItemStack]),
        Vanilla(Arc<StackData>),
        Custom(Vec<ItemStack>),
    }
    struct Frame<'a> {
        items: Backing<'a>,
        index: usize,
        total: Fraction,
        /// Count of the parent stack that owns this nested frame (unused for root frame).
        parent_count: i32,
        prototype: Option<Arc<str>>,
    }
    let mut stack = vec![Frame {
        items: Backing::Borrowed(inside),
        index: 0,
        total: Fraction::ZERO,
        parent_count: 1,
        prototype: None,
    }];
    let base = one_sixteenth();
    while let Some(frame) = stack.last_mut() {
        let children = match &frame.items {
            Backing::Borrowed(slice) => *slice,
            Backing::Vanilla(data) => &data.bundle_contents[..],
            Backing::Custom(decoded) => &decoded[..],
        };
        if let Some(item) = children.get(frame.index) {
            frame.index += 1;
            let count = i32::try_from(item.count).map_err(|_| CustomBundleError::Weight)?;
            if let Some(nested) = nested_contents_of(items, item, component)? {
                let nested = match nested {
                    Cow::Owned(decoded) => Backing::Custom(decoded),
                    Cow::Borrowed([]) => Backing::Borrowed(&[]),
                    Cow::Borrowed(_) => {
                        Backing::Vanilla(item.extra.clone().expect("nonempty bundle has data"))
                    }
                };
                // Only an inherited custom list can introduce an unbounded edge.
                let prototype = (component != BundleSpec::VANILLA.component
                    && item.data().is_none_or(|d| {
                        d.other(component).is_none() && d.other(&format!("!{component}")).is_none()
                    })
                    && items
                        .get(&item.item)
                        .is_some_and(|info| info.custom_components.contains_key(component)))
                .then(|| item.item.clone());
                if prototype.is_some() && stack.iter().any(|f| f.prototype == prototype) {
                    return Err(CustomBundleError::UnsupportedFormat);
                }
                stack.push(Frame {
                    prototype,
                    items: nested,
                    index: 0,
                    total: Fraction::ZERO,
                    parent_count: count,
                });
            } else {
                let w = leaf_item_weight(items, item)?;
                let stacked = w.checked_multiply(Fraction::new(count, 1)?)?;
                frame.total = frame.total.checked_add(stacked)?;
            }
        } else {
            let finished = stack.pop().expect("non-empty frame stack");
            if let Some(parent) = stack.last_mut() {
                let item_w = finished.total.checked_add(base)?;
                let stacked = item_w.checked_multiply(Fraction::new(finished.parent_count, 1)?)?;
                parent.total = parent.total.checked_add(stacked)?;
            } else {
                return Ok(finished.total);
            }
        }
    }
    Ok(Fraction::ZERO)
}

/// `BundleContents.getWeight` for one item (excluding its stack count), iterative.
fn item_weight_for(
    items: &Items,
    stack: &ItemStack,
    component: &str,
) -> Result<Fraction, CustomBundleError> {
    if let Some(nested) = nested_contents_of(items, stack, component)? {
        return Ok(contents_weight_for(items, &nested, component)?.checked_add(one_sixteenth())?);
    }
    leaf_item_weight(items, stack)
}

/// `BundleContents.computeContentWeight` returns an error when its fraction
/// arithmetic exceeds Java's integer bounds. The weight may exceed one.
pub(crate) fn valid_contents_weight(items: &Items, inside: &[ItemStack]) -> bool {
    contents_weight_for(items, inside, BundleSpec::VANILLA.component).is_ok()
}

/// `BundleItem.onDestroyed` (`ItemStack.onDestroyed` for a bundle): the stack
/// is emptied and every stack it held comes back as its own item copy, which
/// `ItemUtils.onContainerDestroyed` drops where the entity lay.
pub fn destroyed(stack: &mut ItemStack) -> Vec<ItemStack> {
    // Read first: a write copies the components a clone still shares.
    if stack
        .extra
        .as_deref()
        .is_none_or(|data| data.bundle_contents.is_empty())
    {
        return Vec::new();
    }
    let Some(data) = stack.extra.as_mut().map(std::sync::Arc::make_mut) else {
        return Vec::new();
    };
    // `set(BUNDLE_CONTENTS, BundleContents.EMPTY)`: no contents and no
    // selected index left.
    let spilled = std::mem::take(&mut data.bundle_contents);
    data.bundle_selected = BundleSelected(-1);
    stack.tidy();
    spilled
}

/// Parameterized destruction drop for any bundle component: empties the component
/// and returns all contained stacks. Leaves `stack` untouched on error or when empty.
pub fn destroyed_for(
    items: &Items,
    stack: &mut ItemStack,
    spec: BundleSpec<'_>,
) -> Result<Vec<ItemStack>, CustomBundleError> {
    let _ = spec.capacity()?;
    if spec.is_vanilla_component() {
        return Ok(destroyed(stack));
    }
    let mut contents = CustomBundleContents::of(items, stack, spec)?;
    if contents.items.is_empty() {
        return Ok(Vec::new());
    }
    let spilled = std::mem::take(&mut contents.items);
    contents.weight = Fraction::ZERO;
    contents.store(items, stack)?;
    Ok(spilled)
}

/// Generalized `BundleContents.Mutable`, parameterized by component id and capacity multiplier.
pub struct CustomBundleContents {
    component: Box<str>,
    capacity: Fraction,
    items: Vec<ItemStack>,
    weight: Fraction,
    /// `selectedItem`: an index into `items`, -1 for none.
    selected: i32,
}

impl CustomBundleContents {
    /// Build bundle contents from an explicit list of items under `spec`, validating
    /// capacity and computing the initial weight once.
    pub fn from_items(
        items: &Items,
        inside: Vec<ItemStack>,
        spec: BundleSpec<'_>,
    ) -> Result<Self, CustomBundleError> {
        let capacity = spec.capacity()?;
        let weight = contents_weight_for(items, &inside, spec.component)?;
        Ok(Self {
            component: spec.component.into(),
            capacity,
            items: inside,
            weight,
            selected: -1,
        })
    }

    /// Read and materialize a stack's bundle contents under `spec`.
    pub fn of(
        items: &Items,
        stack: &ItemStack,
        spec: BundleSpec<'_>,
    ) -> Result<Self, CustomBundleError> {
        let mut contents = Self::from_stack_raw(items, stack, spec)?;
        if crate::item_data::clean_stacks(&mut contents.items, &items.component_defaults) {
            contents.weight = contents_weight_for(items, &contents.items, &contents.component)?;
        }
        Ok(contents)
    }

    fn from_stack_raw(
        items: &Items,
        stack: &ItemStack,
        spec: BundleSpec<'_>,
    ) -> Result<Self, CustomBundleError> {
        let capacity = spec.capacity()?;
        let (inside, selected) = if spec.is_vanilla_component() {
            let inside = contents_of(items, stack)
                .ok_or(CustomBundleError::Missing)?
                .to_vec();
            let selected = stack.data().map_or(-1, |d| d.bundle_selected.0);
            (inside, selected)
        } else {
            let tag = custom_component_tag(items, stack, spec.component)
                .ok_or(CustomBundleError::Missing)?;
            let inside = decode_custom_list(items, tag)?;
            (inside, -1)
        };
        let weight = contents_weight_for(items, &inside, spec.component)?;
        Ok(Self {
            component: spec.component.into(),
            capacity,
            items: inside,
            weight,
            selected,
        })
    }

    /// `getMaxAmountToAdd` for `stack`'s kind of item against `self.capacity`.
    pub fn room_for(&self, items: &Items, stack: &ItemStack) -> Result<u32, CustomBundleError> {
        let remaining = self.capacity.checked_subtract(self.weight)?;
        let weight = item_weight_for(items, stack, &self.component)?;
        let quotient = remaining.checked_divide_by(weight)?;
        Ok(quotient.int_value().max(0) as u32)
    }

    /// `tryInsert`: what fits moves to the front, merged with its kind and split at `max_stack`
    /// as needed. Leaves contents untouched on error.
    pub fn try_insert(
        &mut self,
        items: &Items,
        stack: &mut ItemStack,
        fits: bool,
    ) -> Result<u32, CustomBundleError> {
        if stack.count == 0 || !fits {
            return Ok(0);
        }
        let weight = item_weight_for(items, stack, &self.component)?;
        let remaining = self.capacity.checked_subtract(self.weight)?;
        let room = remaining.checked_divide_by(weight)?.int_value().max(0) as u32;
        let amount = stack.count.min(room);
        if amount == 0 {
            return Ok(0);
        }
        let mut limit = max_stack(items, stack).max(1);
        if &*self.component != BundleSpec::VANILLA.component {
            limit = limit.min(99);
        }
        let merge = if limit > 1 && stack.damage == 0 {
            self.items
                .iter()
                .position(|s| s.count < limit && s.same_item_same_components(stack))
        } else {
            None
        };
        let existing = merge.map_or(0, |i| self.items[i].count);
        let total = u64::from(amount) + u64::from(existing);
        let chunks = total.div_ceil(u64::from(limit));
        let front = ((total - 1) % u64::from(limit)) as u32 + 1;
        // Prepending reverses the split order. Check every prefix, not just the
        // mathematical sum: checked Fraction addition is not associative.
        let mut next = Fraction::ZERO;
        for i in 0..chunks {
            let count = if i == 0 { front } else { limit };
            next = next.checked_add(weight.checked_multiply(Fraction::new(count as i32, 1)?)?)?;
        }
        self.weight = self.remainder_weight(items, next, merge)?;
        if let Some(i) = merge {
            self.items.remove(i);
        }
        let chunks = chunks as usize;
        self.items.reserve(chunks);
        for i in 0..chunks {
            let mut part = stack.clone();
            part.count = if i == 0 { front } else { limit };
            self.items.push(part);
        }
        self.items.rotate_right(chunks);
        stack.count -= amount;
        Ok(amount)
    }

    fn remainder_weight(
        &self,
        items: &Items,
        mut total: Fraction,
        skip: Option<usize>,
    ) -> Result<Fraction, CustomBundleError> {
        for (index, entry) in self.items.iter().enumerate() {
            if Some(index) != skip {
                let count = i32::try_from(entry.count).map_err(|_| CustomBundleError::Weight)?;
                let weight = item_weight_for(items, entry, &self.component)?;
                total = total.checked_add(weight.checked_multiply(Fraction::new(count, 1)?)?)?;
            }
        }
        Ok(total)
    }

    /// `removeOne`: the selected stack, else the first; nothing is selected after.
    pub fn remove_one(&mut self, items: &Items) -> Result<Option<ItemStack>, CustomBundleError> {
        if self.items.is_empty() {
            return Ok(None);
        }
        let at =
            usize::try_from(self.selected).map_or(0, |i| if i < self.items.len() { i } else { 0 });
        let new_weight = self.remainder_weight(items, Fraction::ZERO, Some(at))?;
        let stack = self.items.remove(at);
        self.weight = new_weight;
        self.selected = -1;
        Ok(Some(stack))
    }

    /// Automation extraction from slot 0: takes up to `max` items from the front stack,
    /// ignoring UI selection and preserving any remainder (including overfull stacks).
    pub fn extract_front(
        &mut self,
        items: &Items,
        max: u32,
    ) -> Result<Option<ItemStack>, CustomBundleError> {
        if self.items.is_empty() || max == 0 {
            return Ok(None);
        }
        let take = self.items[0].count.min(max);
        let remaining = self.items[0].count - take;
        let first = if remaining == 0 {
            Fraction::ZERO
        } else {
            let count = i32::try_from(remaining).map_err(|_| CustomBundleError::Weight)?;
            item_weight_for(items, &self.items[0], &self.component)?
                .checked_multiply(Fraction::new(count, 1)?)?
        };
        let new_weight = self.remainder_weight(items, first, Some(0))?;
        let mut out = self.items[0].clone();
        out.count = take;
        if take == self.items[0].count {
            self.items.remove(0);
        } else {
            self.items[0].count -= take;
        }
        self.weight = new_weight;
        self.selected = -1;
        Ok(Some(out))
    }

    /// `getSelectedItemIndex`.
    pub fn selected(&self) -> i32 {
        self.selected
    }

    /// The stacks inside, in display order (the first is the next out).
    pub fn items(&self) -> &[ItemStack] {
        &self.items
    }

    /// Exact occupied weight as vanilla's `Fraction`.
    pub fn weight(&self) -> Fraction {
        self.weight
    }

    /// Configured total capacity as `Fraction` (`multiplier / 1`).
    pub fn capacity(&self) -> Fraction {
        self.capacity
    }

    /// `getNumberOfItemsToShow`: a full grid shows 11 and a `+N`, so the last
    /// row keeps its fourth cell for the count.
    pub fn shown_count(&self) -> usize {
        shown_count(self.items.len())
    }

    /// The items the tooltip shows, and how many sit beyond them.
    pub fn shown(&self) -> (&[ItemStack], u32) {
        let n = self.shown_count();
        let hidden = self.items[n..].iter().map(|s| s.count).sum();
        (&self.items[..n], hidden)
    }

    fn normalized_weight(&self) -> Result<Fraction, ExcessiveWeight> {
        if self.capacity == Fraction::ONE {
            Ok(self.weight)
        } else {
            self.weight.checked_divide_by(self.capacity)
        }
    }

    /// Occupied weight divided by capacity as `f32`.
    pub fn weight_fraction(&self) -> f32 {
        match self.normalized_weight() {
            Ok(w) => w.float_value(),
            Err(_) => self.weight.float_value() / self.capacity.float_value(),
        }
    }

    /// `BundleItem.getFullnessDisplay`: normalized fill clamped to `0.0..=1.0`.
    pub fn fullness_display(&self) -> f32 {
        self.weight_fraction().clamp(0.0, 1.0)
    }

    /// Whether occupied weight has reached or exceeded capacity.
    pub fn is_full(&self) -> bool {
        self.weight.compare_to(self.capacity) != Ordering::Less
    }

    fn scaled_fill(&self, factor: i32) -> i32 {
        if &*self.component == BundleSpec::VANILLA.component && self.capacity == Fraction::ONE {
            return mul_and_truncate(self.weight, factor);
        }
        let scaled = i64::from(self.weight.numerator()) * i64::from(factor);
        let divisor = i64::from(self.weight.denominator()) * i64::from(self.capacity.numerator());
        (scaled / divisor).clamp(0, i64::from(factor)) as i32
    }

    /// `BundleItem.isBarVisible`, `getBarWidth` and `getBarColor`: the fullness bar
    /// (width, RGB), blue until full, then red.
    pub fn bar(&self) -> Option<(i32, u32)> {
        if self.weight.numerator() <= 0 {
            return None;
        }
        let width = (1 + self.scaled_fill(12)).min(13);
        let color = if self.is_full() { 0xFF5454 } else { 0x7087FF };
        Some((width, color))
    }

    /// Build `ClientBundleTooltip` geometry from these decoded contents.
    pub fn tooltip_layout(
        &self,
        x: f32,
        y: f32,
        box_width: f32,
        description_lines: usize,
    ) -> TooltipLayout {
        let offset = ((box_width - 96.0) / 2.0).floor();
        if self.items.is_empty() {
            let description_height = 9.0 * description_lines as f32;
            return TooltipLayout {
                width: 96.0,
                height: description_height + 13.0 + 8.0,
                slots: Vec::new(),
                selected: None,
                overflow: None,
                bar: [x + offset, y + description_height + 4.0],
                fill: 0.0,
                full: false,
                label: Some("item.minecraft.bundle.empty"),
                empty_description: Some([x + offset, y]),
            };
        }
        let (shown, hidden) = self.shown();
        let rows = self.items.len().min(12).div_ceil(4).max(1);
        let grid_height = rows as f32 * 24.0;
        let x_start = x + offset + 96.0;
        let y_start = y + grid_height;
        let mut slots = Vec::with_capacity(shown.len());
        let mut selected = None;
        let mut overflow = None;
        let mut slot = 0;
        for row in 1..=rows {
            for column in 1..=4 {
                let at = [x_start - column as f32 * 24.0, y_start - row as f32 * 24.0];
                if hidden > 0 && row == 1 && column == 1 {
                    overflow = Some((at, hidden));
                } else if slot < shown.len() {
                    let index = shown.len() - 1 - slot;
                    if usize::try_from(self.selected) == Ok(index) {
                        selected = Some(slots.len());
                    }
                    slots.push((at, shown[index].clone()));
                    slot += 1;
                }
            }
        }
        let fill = self.scaled_fill(94).clamp(0, 94) as f32;
        let full = self.is_full();
        TooltipLayout {
            width: 96.0,
            height: grid_height + 13.0 + 8.0,
            slots,
            selected,
            overflow,
            bar: [x + offset, y + grid_height + 4.0],
            fill,
            full,
            label: if full {
                Some("item.minecraft.bundle.full")
            } else {
                None
            },
            empty_description: None,
        }
    }

    /// Write these contents back into the configured component on `bundle`.
    pub fn store(self, items: &Items, bundle: &mut ItemStack) -> Result<(), CustomBundleError> {
        if &*self.component == BundleSpec::VANILLA.component {
            let data = bundle.data_mut();
            data.bundle_contents = self.items;
            data.bundle_selected = BundleSelected(self.selected);
            bundle.tidy();
            return Ok(());
        }
        if self
            .items
            .iter()
            .any(|entry| !(1..=99).contains(&entry.count) || items.get(&entry.item).is_none())
        {
            return Err(CustomBundleError::UnsupportedFormat);
        }
        let encoded = Tag::List(
            self.items
                .iter()
                .map(|stack| crate::item_nbt::item_to_nbt_with_items(stack, items))
                .collect(),
        );
        horizon_core::nbt::validate_component_value(&encoded)
            .map_err(|_| CustomBundleError::UnsupportedFormat)?;
        let default = items
            .get(&bundle.item)
            .and_then(|item| item.custom_components.get(&*self.component));
        let value = (default != Some(&encoded)).then_some(encoded);
        let removed = format!("!{}", self.component);
        let data = bundle.data_mut();
        data.set_other(&removed, None);
        data.set_other(&self.component, value);
        bundle.tidy();
        Ok(())
    }
}

/// Vanilla `BundleContents.Mutable`: thin wrapper over [`CustomBundleContents`]
/// with [`BundleSpec::VANILLA`].
pub struct Contents(CustomBundleContents);

impl Contents {
    /// A component collection may belong to any item, including an item with
    /// no previous bundle_contents component. Returns `None` when weight overflows
    /// vanilla's `Fraction` bounds.
    pub fn from_items(items: &Items, inside: Vec<ItemStack>) -> Option<Self> {
        CustomBundleContents::from_items(items, inside, BundleSpec::VANILLA)
            .ok()
            .map(Self)
    }

    /// The bundle's contents; None when the stack is no bundle or its weight
    /// overflows vanilla's `Fraction` bounds.
    pub fn of(items: &Items, stack: &ItemStack) -> Option<Self> {
        if !is_bundle_item(items, stack) {
            return None;
        }
        CustomBundleContents::of(items, stack, BundleSpec::VANILLA)
            .ok()
            .map(Self)
    }

    fn from_stack(items: &Items, stack: &ItemStack) -> Option<Self> {
        if !is_bundle_item(items, stack) {
            return None;
        }
        CustomBundleContents::from_stack_raw(items, stack, BundleSpec::VANILLA)
            .ok()
            .map(Self)
    }

    /// Remaining capacity for `offered` in a stack's bundle component.
    pub fn room_in_stack(items: &Items, bundle: &ItemStack, offered: &ItemStack) -> Option<u32> {
        let contents =
            CustomBundleContents::from_stack_raw(items, bundle, BundleSpec::VANILLA).ok()?;
        contents.room_for(items, offered).ok()
    }

    /// `getMaxAmountToAdd` for `stack`'s kind of item.
    pub fn room_for(&self, items: &Items, stack: &ItemStack) -> u32 {
        self.0.room_for(items, stack).unwrap_or(0)
    }

    /// `tryInsert`: what fits moves to the front, merged with its kind.
    pub fn try_insert(&mut self, items: &Items, stack: &mut ItemStack, fits: bool) -> u32 {
        self.0.try_insert(items, stack, fits).unwrap_or(0)
    }

    /// `removeOne`: the selected stack, else the first; nothing is selected after.
    pub fn remove_one(&mut self, items: &Items) -> Option<ItemStack> {
        self.0.remove_one(items).ok().flatten()
    }

    /// `getSelectedItemIndex`.
    pub fn selected(&self) -> i32 {
        self.0.selected()
    }

    /// The stacks inside, in display order (the first is the next out).
    pub fn items(&self) -> &[ItemStack] {
        self.0.items()
    }

    /// `getNumberOfItemsToShow`: a full grid shows 11 and a `+N`, so the last
    /// row keeps its fourth cell for the count.
    pub fn shown_count(&self) -> usize {
        self.0.shown_count()
    }

    /// The items the tooltip shows, and how many sit beyond them.
    pub fn shown(&self) -> (&[ItemStack], u32) {
        self.0.shown()
    }

    /// The `Fraction` weight as the float the progress bar reads.
    pub fn weight_fraction(&self) -> f32 {
        self.0.weight_fraction()
    }

    /// `Fraction.ONE`: a full bundle draws the full bar and says so.
    pub fn is_full(&self) -> bool {
        self.0.is_full()
    }

    /// `BundleItem.isBarVisible`, `getBarWidth` and `getBarColor`: the fullness bar
    /// (width, RGB), blue until the bundle is full, then red.
    pub fn bar(&self) -> Option<(i32, u32)> {
        self.0.bar()
    }

    /// `toImmutable`, written back into the bundle's component.
    pub fn store(self, bundle: &mut ItemStack) {
        let data = bundle.data_mut();
        data.bundle_contents = self.0.items;
        data.bundle_selected = BundleSelected(self.0.selected);
        bundle.tidy();
    }
}

/// `BundleItem.toggleSelectedItem`: select `index`, or nothing when it is the
/// selected one already or outside the contents.
pub fn toggle_selected(bundle: &mut ItemStack, index: i32) {
    let Some(data) = bundle.extra.as_deref() else {
        return;
    };
    let inside = (0..data.bundle_contents.len() as i32).contains(&index);
    let selected = if data.bundle_selected.0 != index && inside {
        index
    } else {
        -1
    };
    if data.bundle_selected.0 == selected {
        return;
    }
    if let Some(data) = bundle.extra.as_mut().map(std::sync::Arc::make_mut) {
        data.bundle_selected = BundleSelected(selected);
    }
}

#[cfg(test)]
#[path = "bundle_component_tests.rs"]
mod component_tests;

// ------------------------------------------------------------- the tooltip

/// `ClientBundleTooltip`'s geometry, relative to the tooltip box's top-left:
/// the 96 pixel column of a 4 wide slot grid and the progress bar under it.
#[derive(Clone, Debug, PartialEq)]
pub struct TooltipLayout {
    /// The component's own width (96) and height, the text's excluded.
    pub width: f32,
    pub height: f32,
    /// Each slot's top-left and the stack in it, in drawing order.
    pub slots: Vec<([f32; 2], ItemStack)>,
    /// The position in `slots` of the selected item, which is drawn highlighted.
    pub selected: Option<usize>,
    /// The `+N` of the items past the grid: its top-left and the count.
    pub overflow: Option<([f32; 2], u32)>,
    /// The progress bar's top-left, its fill's width out of 94, and whether
    /// the weight fills it (the full sprite).
    pub bar: [f32; 2],
    pub fill: f32,
    pub full: bool,
    /// `item.minecraft.bundle.empty` / `.full`, centred over the bar.
    pub label: Option<&'static str>,
    /// An empty bundle's description, wrapped at `width` from here.
    pub empty_description: Option<[f32; 2]>,
}

/// Parameterized tooltip layout for any bundle component under `spec`.
pub fn tooltip_layout_for(
    items: &Items,
    stack: &ItemStack,
    spec: BundleSpec<'_>,
    x: f32,
    y: f32,
    box_width: f32,
    description_lines: usize,
) -> Result<TooltipLayout, CustomBundleError> {
    let contents = CustomBundleContents::from_stack_raw(items, stack, spec)?;
    Ok(contents.tooltip_layout(x, y, box_width, description_lines))
}

/// The tooltip of a bundle's contents (`ClientBundleTooltip`), or None when
/// the stack is not a bundle. `x`/`y` are the box's top-left, `box_width` the
/// tooltip's width, which the component is centred in.
pub fn tooltip_layout(
    items: &Items,
    stack: &ItemStack,
    x: f32,
    y: f32,
    box_width: f32,
    description_lines: usize,
) -> Option<TooltipLayout> {
    let contents = Contents::from_stack(items, stack)?;
    Some(
        contents
            .0
            .tooltip_layout(x, y, box_width, description_lines),
    )
}

#[cfg(test)]
mod tooltip_tests {
    use super::*;

    /// The prepared resources, when they are on this machine: the tooltip
    /// asks the item registry whether a stack is a bundle.
    fn items() -> Option<Items> {
        crate::items::prepared_items()
    }

    fn bundle_with(counts: &[(&str, u32)]) -> ItemStack {
        let mut bundle = ItemStack::new("minecraft:bundle", 1);
        bundle.data_mut().bundle_contents = counts
            .iter()
            .map(|(item, n)| ItemStack::new(item, *n))
            .collect();
        bundle
    }

    #[test]
    fn a_grid_shows_twelve_stacks_and_counts_the_rest() {
        let Some(items) = items() else { return };
        let twelve: Vec<(&str, u32)> = (0..12).map(|_| ("minecraft:stone", 1)).collect();
        let layout = tooltip_layout(&items, &bundle_with(&twelve), 0.0, 0.0, 96.0, 2).unwrap();
        assert_eq!(layout.slots.len(), 12);
        assert_eq!(layout.overflow, None);
        assert_eq!(layout.height, 3.0 * 24.0 + 13.0 + 8.0);
        // Rows fill bottom-up and columns right-to-left: the twelfth item is in
        // the bottom-right cell, the first in the top-left.
        assert_eq!(layout.slots[0].0, [96.0 - 24.0, 3.0 * 24.0 - 24.0]);
        assert_eq!(&*layout.slots[0].1.item, "minecraft:stone");
        assert_eq!(layout.slots[11].0, [0.0, 0.0]);
        // A wider tooltip centres the 96 pixel column in it.
        let centred = tooltip_layout(&items, &bundle_with(&twelve), 0.0, 0.0, 120.0, 2).unwrap();
        assert_eq!(centred.slots[0].0[0], 12.0 + 96.0 - 24.0);
        // Thirteen stacks: `getNumberOfItemsToShow` leaves the last row room
        // for the count, so 8 slots show and `+6` (four stones and two dirt)
        // takes the first cell.
        let mut counts = twelve;
        counts.push(("minecraft:dirt", 2));
        let layout = tooltip_layout(&items, &bundle_with(&counts), 0.0, 0.0, 96.0, 2).unwrap();
        assert_eq!(layout.slots.len(), 8);
        assert_eq!(layout.overflow, Some(([96.0 - 24.0, 48.0], 6)));
    }

    #[test]
    fn the_bar_fills_with_the_weight_and_an_empty_bundle_explains_itself() {
        let Some(items) = items() else { return };
        let layout = tooltip_layout(&items, &bundle_with(&[]), 4.0, 8.0, 96.0, 2).unwrap();
        assert!(layout.slots.is_empty());
        assert_eq!(layout.fill, 0.0);
        assert_eq!(layout.label, Some("item.minecraft.bundle.empty"));
        assert_eq!(layout.empty_description, Some([4.0, 8.0]));
        assert_eq!(layout.bar, [4.0, 8.0 + 18.0 + 4.0]);
        // A bundle holding one 64 stack is full: the whole bar, the full label.
        let layout = tooltip_layout(
            &items,
            &bundle_with(&[("minecraft:stone", 64)]),
            0.0,
            0.0,
            96.0,
            2,
        )
        .unwrap();
        assert!(layout.full);
        assert_eq!(layout.fill, 94.0);
        assert_eq!(layout.label, Some("item.minecraft.bundle.full"));
        // Something that is not a bundle has no component.
        let dirt = ItemStack::new("minecraft:dirt", 1);
        assert!(tooltip_layout(&items, &dirt, 0.0, 0.0, 96.0, 2).is_none());
    }
    /// Deeply nested bundles with large counts multiply past Java's integer
    /// bounds: the checked fraction arithmetic refuses them instead of
    /// overflowing (or recursing without bound) on the unchecked path.
    #[test]
    fn deeply_nested_overweight_contents_are_refused() {
        let Some(items) = items() else { return };
        let mut inner = ItemStack::new("minecraft:stone", 64);
        for _ in 0..20 {
            let mut bundle = ItemStack::new("minecraft:bundle", 99);
            bundle.data_mut().bundle_contents = vec![inner];
            inner = bundle;
        }
        assert!(Contents::from_items(&items, vec![inner]).is_none());
    }
    /// `getEmptyBundleBackgroundHeight`: the description's wrapped height (9 a
    /// line) plus the bar's 13 and the tooltip's 8, not a fixed two lines.
    #[test]
    fn an_empty_bundles_height_follows_its_description_lines() {
        let Some(items) = items() else { return };
        let layout = tooltip_layout(&items, &bundle_with(&[]), 4.0, 8.0, 96.0, 3).unwrap();
        assert_eq!(layout.height, 3.0 * 9.0 + 13.0 + 8.0);
        assert_eq!(layout.bar, [4.0, 8.0 + 3.0 * 9.0 + 4.0]);
        assert_eq!(layout.empty_description, Some([4.0, 8.0]));
    }

    #[test]
    fn bundle_removes_selected_item_or_defaults_to_last_inserted() {
        let Some(items) = items() else { return };
        let bundle = bundle_with(&[
            ("minecraft:dirt", 5),
            ("minecraft:stone", 10),
            ("minecraft:apple", 2),
        ]);
        // Initially, selected is -1. remove_one takes index 0 (dirt, first stack).
        let mut contents = Contents::of(&items, &bundle).unwrap();
        assert_eq!(contents.selected(), -1);
        let removed = contents.remove_one(&items).unwrap();
        assert_eq!(&*removed.item, "minecraft:dirt");
        assert_eq!(removed.count, 5);

        // When an item is explicitly selected (e.g. index 2: apple):
        let mut bundle = bundle_with(&[
            ("minecraft:dirt", 5),
            ("minecraft:stone", 10),
            ("minecraft:apple", 2),
        ]);
        toggle_selected(&mut bundle, 2);
        let mut contents = Contents::of(&items, &bundle).unwrap();
        assert_eq!(contents.selected(), 2);
        let removed = contents.remove_one(&items).unwrap();
        assert_eq!(&*removed.item, "minecraft:apple");
        assert_eq!(removed.count, 2);
        assert_eq!(contents.selected(), -1);
    }
}

#[cfg(test)]
mod stack_size_tests {
    use super::*;

    /// Stone with its own `max_stack_size`, or with the component removed
    /// (`!minecraft:max_stack_size`).
    fn stone(size: Option<i32>, count: u32) -> ItemStack {
        let mut stack = ItemStack::new("minecraft:stone", count);
        let data = stack.data_mut();
        match size {
            Some(n) => data.set_other("minecraft:max_stack_size", Some(Tag::Int(n))),
            None => data.set_other(
                "!minecraft:max_stack_size",
                Some(Tag::Compound(Default::default())),
            ),
        };
        stack.tidy();
        stack
    }

    /// `BundleContents.getWeight` weighs a stack by
    /// `1 / ItemStack.getMaxStackSize()`: four stones with a `max_stack_size`
    /// of 4 fill a bundle, and one whose component is removed is vanilla's
    /// `getOrDefault` default of 1, which fills it on its own.
    #[test]
    fn a_bundle_weighs_a_stack_by_its_own_max_stack_size() {
        let Some(items) = crate::items::prepared_items() else {
            return;
        };
        let bundle = ItemStack::new("minecraft:bundle", 1);
        let mut four = stone(Some(4), 8);
        let mut contents = Contents::of(&items, &bundle).expect("a bundle");
        assert_eq!(contents.room_for(&items, &four), 4);
        assert_eq!(contents.try_insert(&items, &mut four, true), 4);
        assert_eq!(four.count, 4);
        assert!(contents.is_full());
        let mut one = stone(None, 2);
        let mut contents = Contents::of(&items, &bundle).expect("a bundle");
        assert_eq!(contents.room_for(&items, &one), 1);
        assert_eq!(contents.try_insert(&items, &mut one, true), 1);
        assert_eq!(one.count, 1);
        assert!(contents.is_full());
    }
}

#[cfg(test)]
mod custom_bundle_tests {
    use super::*;
    use crate::items::ItemInfo;
    use horizon_client_core::nbt_value::string;

    const POUCH_COMPONENT: &str = "mymod:pouch_contents";

    fn test_items() -> Items {
        let mut items = Items::empty();
        let map = std::sync::Arc::make_mut(&mut items.items);
        let add = |map: &mut std::collections::HashMap<std::sync::Arc<str>, ItemInfo>,
                   id: &str,
                   max_stack: u32,
                   bundle: bool,
                   custom_default: Option<(&str, Tag)>| {
            let mut info = ItemInfo {
                id: id.into(),
                max_stack,
                bundle,
                components: vec!["minecraft:max_stack_size".into()],
                ..Default::default()
            };
            if bundle {
                info.components.push("minecraft:bundle_contents".into());
            }
            if let Some((k, v)) = custom_default {
                info.custom_components.insert(k.into(), v);
            }
            map.insert(id.into(), info);
        };
        add(map, "minecraft:stone", 64, false, None);
        add(map, "minecraft:arrow", 64, false, None);
        add(map, "minecraft:ender_pearl", 16, false, None);
        add(map, "minecraft:apple", 64, false, None);
        add(map, "minecraft:bundle", 1, true, None);
        add(
            map,
            "mymod:pouch",
            1,
            false,
            Some((POUCH_COMPONENT, Tag::List(vec![]))),
        );
        items
    }

    fn pouch_with_raw(raw: Tag) -> ItemStack {
        let mut stack = ItemStack::new("mymod:pouch", 1);
        stack.data_mut().set_other(POUCH_COMPONENT, Some(raw));
        stack
    }

    #[test]
    fn custom_bundle_multiplier_splits_stacks_and_computes_metrics() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 2);
        let mut pouch = ItemStack::new("mymod:pouch", 1);
        let mut contents = CustomBundleContents::of(&items, &pouch, spec).unwrap();
        assert_eq!(contents.bar(), None);
        assert_eq!(contents.fullness_display().to_bits(), 0.0_f32.to_bits());
        assert!(!contents.is_full());
        assert_eq!(
            contents
                .room_for(&items, &ItemStack::new("minecraft:stone", 1))
                .unwrap(),
            128
        );

        let mut stack1 = ItemStack::new("minecraft:stone", 64);
        assert_eq!(contents.try_insert(&items, &mut stack1, true).unwrap(), 64);
        assert_eq!(stack1.count, 0);
        assert!(!contents.is_full());
        assert_eq!(contents.fullness_display().to_bits(), 0.5_f32.to_bits());
        assert_eq!(contents.bar(), Some((7, 0x7087FF)));

        // Inserting another 64 stone splits at max_stack (64) rather than creating a 128 stack.
        let mut stack2 = ItemStack::new("minecraft:stone", 64);
        assert_eq!(contents.try_insert(&items, &mut stack2, true).unwrap(), 64);
        assert_eq!(contents.items().len(), 2);
        assert_eq!(contents.items()[0].count, 64);
        assert_eq!(contents.items()[1].count, 64);
        assert!(contents.is_full());
        assert_eq!(contents.fullness_display().to_bits(), 1.0_f32.to_bits());
        assert_eq!(contents.bar(), Some((13, 0xFF5454)));

        // Store and reload from custom component NBT.
        contents.store(&items, &mut pouch).unwrap();
        let mut reloaded = CustomBundleContents::of(&items, &pouch, spec).unwrap();
        assert_eq!(reloaded.items().len(), 2);
        assert!(reloaded.is_full());
        let first = reloaded.remove_one(&items).unwrap().unwrap();
        assert_eq!(first, ItemStack::new("minecraft:stone", 64));
        assert!(!reloaded.is_full());
    }

    #[test]
    fn deep_vanilla_bundles_resume_at_each_sibling() {
        let items = test_items();
        let mut inner = ItemStack::new("minecraft:stone", 1);
        for _ in 0..128 {
            let mut outer = ItemStack::new("minecraft:bundle", 1);
            outer.data_mut().bundle_contents = vec![inner, ItemStack::new("minecraft:arrow", 1)];
            inner = outer;
        }
        // The initial stone plus 128 lots of (1/16 bundle + 1/64 arrow).
        let contents =
            CustomBundleContents::from_items(&items, vec![inner], BundleSpec::VANILLA).unwrap();
        assert_eq!(contents.weight(), Fraction::new(641, 64).unwrap());
    }

    #[test]
    fn nested_weight_must_fit_before_multiplying_by_the_bundle_count() {
        let items = test_items();
        let mut leaf = ItemStack::new("minecraft:stone", 1);
        leaf.data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(140_000_001)));
        let mut bundle = ItemStack::new("minecraft:bundle", 16);
        bundle.data_mut().bundle_contents = vec![leaf];
        // Adding 1/16 overflows the denominator, even though a later
        // multiplication by 16 would bring the reduced result back in range.
        assert_eq!(
            CustomBundleContents::from_items(&items, vec![bundle], BundleSpec::VANILLA).err(),
            Some(CustomBundleError::Weight)
        );
    }

    #[test]
    fn custom_bundle_defaults_only_reject_active_cycles() {
        let mut items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 2);
        let pouch = ItemStack::new("mymod:pouch", 1);
        let siblings = vec![pouch.clone(), pouch.clone()];
        let contents = CustomBundleContents::from_items(&items, siblings, spec).unwrap();
        assert_eq!(contents.weight(), Fraction::new(1, 8).unwrap());
        std::sync::Arc::make_mut(&mut items.items)
            .get_mut("mymod:pouch")
            .unwrap()
            .custom_components
            .insert(
                POUCH_COMPONENT.into(),
                Tag::List(vec![crate::item_nbt::item_to_nbt(&pouch)]),
            );
        assert_eq!(
            CustomBundleContents::of(&items, &pouch, spec).err(),
            Some(CustomBundleError::UnsupportedFormat)
        );
        assert_eq!(
            CustomBundleContents::of(&items, &pouch_with_raw(Tag::List(vec![])), spec)
                .unwrap()
                .weight(),
            Fraction::ZERO
        );
    }

    #[test]
    fn custom_bundle_checks_prefixes_before_mutation() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 2);
        let entry = |limit, count| {
            let mut stack = ItemStack::new("minecraft:stone", count);
            stack
                .data_mut()
                .set_other("minecraft:max_stack_size", Some(Tag::Int(limit)));
            stack
        };
        let mut list: Vec<_> = [43, 47, 53, 59, 61]
            .into_iter()
            .map(|limit| entry(limit, 1))
            .collect();
        list.push(entry(64, 64));
        let display = CustomBundleContents::from_items(&items, list.clone(), spec).unwrap();
        assert_eq!(display.bar().unwrap().0, 7);
        list.pop();
        list.push(entry(43, 42));
        let mut contents = CustomBundleContents::from_items(&items, list.clone(), spec).unwrap();
        let mut offered = entry(37, 1);
        assert_eq!(
            contents.try_insert(&items, &mut offered, true),
            Err(CustomBundleError::Weight)
        );
        assert_eq!(offered.count, 1);
        assert_eq!(contents.items(), list);
        list.insert(0, entry(37, 1));
        list.insert(0, entry(37, 36));
        let mut contents = CustomBundleContents::from_items(&items, list.clone(), spec).unwrap();
        assert_eq!(contents.remove_one(&items), Err(CustomBundleError::Weight));
        assert_eq!(
            contents.extract_front(&items, 36),
            Err(CustomBundleError::Weight)
        );
        assert_eq!(contents.items(), list);
    }

    #[test]
    fn custom_bundle_store_rejects_unsendable_entries_without_overwriting() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 2);
        let mut pouch = ItemStack::new("mymod:pouch", 1);
        let mut deep = ItemStack::new("minecraft:stone", 1);
        let mut tag = Tag::Int(1);
        for _ in 0..512 {
            tag = Tag::List(vec![tag]);
        }
        deep.data_mut().set_other("mymod:payload", Some(tag));
        for entry in [ItemStack::new("minecraft:stone", 100), deep] {
            let contents = CustomBundleContents::from_items(&items, vec![entry], spec).unwrap();
            assert_eq!(
                contents.store(&items, &mut pouch),
                Err(CustomBundleError::UnsupportedFormat)
            );
            assert_eq!(pouch, ItemStack::new("mymod:pouch", 1));
        }
    }

    #[test]
    fn custom_bundle_supports_40_deep_nesting_iteratively() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 16);
        let mut current = ItemStack::new("mymod:pouch", 1);
        for _ in 0..40 {
            let mut outer = ItemStack::new("mymod:pouch", 1);
            let mut c = CustomBundleContents::of(&items, &outer, spec).unwrap();
            let moved = c.try_insert(&items, &mut current, true).unwrap();
            assert_eq!(moved, 1);
            c.store(&items, &mut outer).unwrap();
            current = outer;
        }
        let contents = CustomBundleContents::of(&items, &current, spec).unwrap();
        // 40 nested pouches, each adding 1/16 -> 40/16 = 5/2.
        assert_eq!(contents.weight(), Fraction::new(5, 2).unwrap());
    }

    #[test]
    fn custom_bundle_decoder_accepts_extra_keys_and_float_counts_and_refuses_bad_payloads() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 1);

        // Extra entry keys and float count are accepted; extra keys drop on re-encode.
        let mut pouch = pouch_with_raw(Tag::List(vec![Tag::compound([
            ("id", string("minecraft:stone")),
            ("count", Tag::Float(4.8_f32.to_bits())),
            ("unknown_extra", Tag::Int(99)),
        ])]));
        let contents = CustomBundleContents::of(&items, &pouch, spec).unwrap();
        assert_eq!(contents.items(), &[ItemStack::new("minecraft:stone", 4)]);
        contents.store(&items, &mut pouch).unwrap();
        let Tag::List(entries) = pouch.data().unwrap().other(POUCH_COMPONENT).unwrap() else {
            panic!("expected list");
        };
        assert!(entries[0].get("unknown_extra").is_none());

        // Non-list payload -> UnsupportedFormat.
        assert_eq!(
            CustomBundleContents::of(&items, &pouch_with_raw(Tag::Int(1)), spec).err(),
            Some(CustomBundleError::UnsupportedFormat)
        );
        // Unknown item id -> UnsupportedFormat.
        let unknown = pouch_with_raw(Tag::List(vec![Tag::compound([(
            "id",
            string("mymod:unregistered"),
        )])]));
        assert_eq!(
            CustomBundleContents::of(&items, &unknown, spec).err(),
            Some(CustomBundleError::UnsupportedFormat)
        );
        // Refused consume effect -> UnsupportedFormat.
        let bad_consume = pouch_with_raw(Tag::List(vec![Tag::compound([
            ("id", string("minecraft:apple")),
            (
                "components",
                Tag::compound([(
                    "minecraft:consumable",
                    Tag::compound([(
                        "on_consume_effects",
                        Tag::List(vec![Tag::compound([("type", Tag::Int(1))])]),
                    )]),
                )]),
            ),
        ])]));
        assert_eq!(
            CustomBundleContents::of(&items, &bad_consume, spec).err(),
            Some(CustomBundleError::UnsupportedFormat)
        );
        // Malformed nested custom bundle propagates UnsupportedFormat.
        let bad_nested = pouch_with_raw(Tag::List(vec![Tag::compound([
            ("id", string("mymod:pouch")),
            (
                "components",
                Tag::compound([(POUCH_COMPONENT, Tag::Int(42))]),
            ),
        ])]));
        assert_eq!(
            CustomBundleContents::of(&items, &bad_nested, spec).err(),
            Some(CustomBundleError::UnsupportedFormat)
        );
    }

    #[test]
    fn custom_bundle_destroyed_and_tooltip_layout_work() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 2);
        let mut pouch = ItemStack::new("mymod:pouch", 1);
        let mut contents = CustomBundleContents::of(&items, &pouch, spec).unwrap();
        assert_eq!(
            contents
                .try_insert(&items, &mut ItemStack::new("minecraft:arrow", 64), true)
                .unwrap(),
            64
        );
        contents.store(&items, &mut pouch).unwrap();

        // Half-full 2x pouch: fill is 47 out of 94, not full.
        let layout = tooltip_layout_for(&items, &pouch, spec, 0.0, 0.0, 96.0, 2).unwrap();
        assert_eq!(layout.slots.len(), 1);
        assert_eq!(layout.fill, 47.0);
        assert!(!layout.full);
        assert_eq!(layout.label, None);

        // Destruction empties the custom component and returns spilled stacks.
        let spilled = destroyed_for(&items, &mut pouch, spec).unwrap();
        assert_eq!(spilled, vec![ItemStack::new("minecraft:arrow", 64)]);
        let after = CustomBundleContents::of(&items, &pouch, spec).unwrap();
        assert!(after.items().is_empty());
        assert_eq!(destroyed_for(&items, &mut pouch, spec).unwrap(), vec![]);
    }

    #[test]
    fn custom_bundle_handles_overfull_excessive_weight_and_bad_multipliers() {
        let items = test_items();
        let spec = BundleSpec::new(POUCH_COMPONENT, 1);

        // Invalid multipliers (0 and > i32::MAX) return Weight error.
        let pouch = ItemStack::new("mymod:pouch", 1);
        assert_eq!(
            CustomBundleContents::of(&items, &pouch, BundleSpec::new(POUCH_COMPONENT, 0)).err(),
            Some(CustomBundleError::Weight)
        );
        assert_eq!(
            CustomBundleContents::of(
                &items,
                &pouch,
                BundleSpec::new(POUCH_COMPONENT, i32::MAX as u32 + 1)
            )
            .err(),
            Some(CustomBundleError::Weight)
        );

        // Overfull contents: room is 0, is_full is true, bar is red/13.
        let overfull = CustomBundleContents::from_items(
            &items,
            vec![
                ItemStack::new("minecraft:stone", 64),
                ItemStack::new("minecraft:stone", 32),
            ],
            spec,
        )
        .unwrap();
        assert!(overfull.is_full());
        assert_eq!(
            overfull
                .room_for(&items, &ItemStack::new("minecraft:stone", 1))
                .unwrap(),
            0
        );
        assert_eq!(overfull.bar(), Some((13, 0xFF5454)));

        // Excessive total weight (coprime max_stack_size denominators overflowing i32).
        let stack_with_max = |max: i32| {
            let mut s = ItemStack::new("minecraft:stone", 1);
            s.data_mut()
                .set_other("minecraft:max_stack_size", Some(Tag::Int(max)));
            s
        };
        let huge: Vec<ItemStack> = [97, 89, 83, 79, 73, 71]
            .into_iter()
            .map(stack_with_max)
            .collect();
        assert_eq!(
            CustomBundleContents::from_items(&items, huge.clone(), spec).err(),
            Some(CustomBundleError::Weight)
        );
        // Vanilla Contents::from_items also refuses excessive weight.
        assert!(Contents::from_items(&items, huge).is_none());
    }
}
