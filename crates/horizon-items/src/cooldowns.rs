//! `Player.getCooldowns()` (`ItemCooldowns`) as the game keeps it: the
//! `use_cooldown` component's entries by cooldown group, counted down once a
//! tick, and the percent `GuiGraphicsExtractor.itemCooldown` shades a slot
//! by. The world crate's `item_cooldowns` models vanilla's hash map and its
//! observers for the parity harness; this is the same data with the lookup a
//! slot needs, and no observer (vanilla's own player uses the plain class).
use crate::items::ItemStack;
use horizon_core::nbt::Tag;
use std::collections::HashMap;
use std::sync::Arc;

/// A stack's `minecraft:use_cooldown` component.
#[derive(Clone, Debug, PartialEq)]
pub struct UseCooldown {
    pub seconds: f32,
    /// `cooldown_group`: the group the entry is filed under, else the item.
    pub group: Option<Arc<str>>,
}
impl UseCooldown {
    /// `UseCooldown.ticks`: the seconds in ticks, truncated.
    pub fn ticks(&self) -> i32 {
        (self.seconds * 20.0) as i32
    }
    /// The component as `items.json` holds it.
    pub fn from_json(v: &serde_json::Value) -> Option<Self> {
        let seconds = v.get("seconds")?.as_f64()? as f32;
        Some(Self {
            seconds,
            group: v
                .get("cooldown_group")
                .and_then(|g| g.as_str())
                .map(Arc::from),
        })
    }
    /// The component as a stack's saved `components` holds it.
    pub fn from_tag(t: &Tag) -> Option<Self> {
        let (seconds, group) = Self::fields_from_tag(t)?;
        Some(Self {
            seconds,
            group: group.and_then(|tag| match tag {
                Tag::String(s) => Some(Arc::from(s.to_string_lossy())),
                _ => None,
            }),
        })
    }
    /// Borrow the persistent record fields, using `NbtOps`' boxed-number float conversion.
    /// Codec validation belongs to the caller; this also serves existing saved-stack readers.
    pub fn fields_from_tag(t: &Tag) -> Option<(f32, Option<&Tag>)> {
        let Tag::Compound(c) = t else {
            return None;
        };
        let field = |name: &str| {
            c.iter()
                .find(|(key, _)| key.0.iter().copied().eq(name.encode_utf16()))
                .map(|(_, value)| value)
        };
        let seconds = horizon_world::datafix::dynamic::as_number(field("seconds")?)?.float_value();
        Some((seconds, field("cooldown_group")))
    }
}

/// The component a stack carries: its own patch first (`ItemStack.get`), then
/// the item's default from `items.json` (`ItemInfo::use_cooldown`). A
/// `!minecraft:use_cooldown` removal patch leaves the lookup empty, so the
/// prototype default does not come back.
pub fn component(stack: &ItemStack, default: Option<&UseCooldown>) -> Option<UseCooldown> {
    if stack
        .data()
        .is_some_and(|d| d.other("!minecraft:use_cooldown").is_some())
    {
        return None;
    }
    stack
        .data()
        .and_then(|d| d.other("minecraft:use_cooldown"))
        .and_then(UseCooldown::from_tag)
        .or_else(|| default.cloned())
}

/// `ItemCooldowns.getCooldownGroup`: the component's group, else the item id.
pub fn group(stack: &ItemStack, default: Option<&UseCooldown>) -> Arc<str> {
    component(stack, default)
        .and_then(|c| c.group)
        .unwrap_or_else(|| Arc::clone(&stack.item))
}

/// `ItemCooldowns`: start and end ticks by group, and the tick counter.
#[derive(Clone, Debug, Default)]
pub struct Cooldowns {
    tick_count: i32,
    entries: HashMap<Arc<str>, (i32, i32)>,
}
impl Cooldowns {
    /// `getCooldownPercent`: what is left of the entry, from 1 to 0.
    pub fn percent(&self, group: &str, partial_tick: f32) -> f32 {
        let Some((start, end)) = self.entries.get(group) else {
            return 0.0;
        };
        let duration = end.wrapping_sub(*start) as f32;
        let remaining = *end as f32 - (self.tick_count as f32 + partial_tick);
        // Vanilla 26.4 clamps with java.lang.Math.clamp (max(min, min(max, v))),
        // whose signed-zero handling maps a -0.0 quotient to +0.0.
        let value = remaining / duration;
        if value == 0.0 {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        }
    }
    /// `isOnCooldown`: whether the group still has time to run.
    pub fn is_on_cooldown(&self, group: &str) -> bool {
        self.percent(group, 0.0) > 0.0
    }
    /// Largest non-negative duration `add` can store without `tick_count + ticks` wrapping.
    pub fn max_duration(&self) -> i32 {
        i32::MAX.saturating_sub(self.tick_count.max(0))
    }
    /// `addCooldown`.
    pub fn add(&mut self, group: Arc<str>, ticks: i32) {
        self.entries.insert(
            group,
            (self.tick_count, self.tick_count.wrapping_add(ticks)),
        );
    }
    /// `ItemCooldowns.tick`: the counter, then every entry that has run out,
    /// which it hands back (`onCooldownEnded`).
    pub fn tick(&mut self) -> Vec<Arc<str>> {
        self.tick_count = self.tick_count.wrapping_add(1);
        let done: Vec<Arc<str>> = self
            .entries
            .iter()
            .filter(|(_, (_, end))| *end <= self.tick_count)
            .map(|(group, _)| Arc::clone(group))
            .collect();
        self.entries.retain(|_, (_, end)| *end > self.tick_count);
        done
    }
    /// `removeCooldown`.
    pub fn remove(&mut self, group: &str) {
        self.entries.remove(group);
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Each group still cooling down and its ticks left, in no set order.
    pub fn remaining(&self) -> impl Iterator<Item = (&Arc<str>, i32)> {
        self.entries
            .iter()
            .map(|(group, (_, end))| (group, end.wrapping_sub(self.tick_count)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stack(item: &str) -> ItemStack {
        ItemStack::new(item, 1)
    }

    #[test]
    fn the_percent_falls_from_one_to_zero_over_the_entry() {
        let mut c = Cooldowns::default();
        c.add(Arc::from("minecraft:ender_pearl"), 20);
        assert!(c.is_on_cooldown("minecraft:ender_pearl"));
        assert_eq!(c.percent("minecraft:ender_pearl", 0.0), 1.0);
        for _ in 0..10 {
            assert!(c.tick().is_empty());
        }
        assert_eq!(c.percent("minecraft:ender_pearl", 0.0), 0.5);
        // The partial tick moves it within the tick.
        assert_eq!(c.percent("minecraft:ender_pearl", 0.5), 0.475);
        for _ in 0..9 {
            c.tick();
        }
        assert!(c.is_on_cooldown("minecraft:ender_pearl"));
        // ItemCooldowns.tick drops the entry at its end tick, and says so.
        assert_eq!(c.tick(), [Arc::<str>::from("minecraft:ender_pearl")]);
        assert!(!c.is_on_cooldown("minecraft:ender_pearl"));
        assert!(c.is_empty());
        assert_eq!(c.percent("minecraft:ender_pearl", 0.0), 0.0);
    }

    #[test]
    fn the_group_comes_from_the_stack_then_the_item() {
        let pearl = stack("minecraft:ender_pearl");
        let default = UseCooldown::from_json(&json!({"seconds": 1.0})).expect("the component");
        assert_eq!(&*group(&pearl, Some(&default)), "minecraft:ender_pearl");
        // A stack's own component overrides the item's, group included.
        let mut grouped = stack("minecraft:ender_pearl");
        grouped.data_mut().set_other(
            "minecraft:use_cooldown",
            Some(Tag::compound([
                ("seconds", Tag::Float(2.0f32.to_bits())),
                ("cooldown_group", Tag::String("minecraft:pearls".into())),
            ])),
        );
        let c = component(&grouped, Some(&default)).expect("the stack's component");
        assert_eq!(c.ticks(), 40);
        assert_eq!(&*group(&grouped, Some(&default)), "minecraft:pearls");
        // An item without the component has no cooldown.
        assert!(component(&stack("minecraft:dirt"), None).is_none());
    }

    #[test]
    fn the_seconds_read_from_any_numeric_tag() {
        let from = |seconds: Tag| UseCooldown::from_tag(&Tag::compound([("seconds", seconds)]));
        // An integer tag was dropped before (#7638); seconds: 5 is 100 ticks.
        let int = from(Tag::Int(5)).expect("the component");
        assert_eq!(int.seconds, 5.0);
        assert_eq!(int.ticks(), 100);
        // The other numeric tags read the same way.
        assert_eq!(from(Tag::Byte(5)).unwrap().seconds, 5.0);
        assert_eq!(from(Tag::Long(5)).unwrap().seconds, 5.0);
        assert_eq!(from(Tag::Double(2.5f64.to_bits())).unwrap().seconds, 2.5);
        // The float path keeps working.
        assert_eq!(from(Tag::Float(5.0f32.to_bits())).unwrap().seconds, 5.0);
    }
}
