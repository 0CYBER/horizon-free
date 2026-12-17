//! Click planner for inventory stack sorting: computes a sequence of ordinary left-pickup
//! clicks starting and ending with an empty hand so any vanilla server accepts them.
//! Partial stacks of matching items merge first, then stacks are arranged in rank order
//! (full stacks before partial stacks, empty slots last).

use mod_api::{ItemResource, ItemStack};

/// Sort order key for a stack: registry/order index, then display/item name.
pub type Rank = (usize, String);

/// Whether two stacks can merge into one stack (same item id and identical components).
pub fn same_stack_kind(a: &ItemStack, b: &ItemStack) -> bool {
    ItemResource::of(a).matches(b)
}

/// Hand + slots simulator under vanilla `AbstractContainerMenu.doClick` left `PICKUP`.
struct Sim<'a> {
    slots: Vec<Option<ItemStack>>,
    hand: Option<ItemStack>,
    max: &'a dyn Fn(&ItemStack) -> u32,
    clicks: Vec<usize>,
}

impl Sim<'_> {
    fn click(&mut self, i: usize) {
        self.clicks.push(i);
        let slot = self.slots[i].take();
        match (self.hand.take(), slot) {
            (None, s) => self.hand = s,
            (Some(h), None) => self.slots[i] = Some(h),
            (Some(h), Some(mut s)) if same_stack_kind(&s, &h) => {
                let n = (self.max)(&s).saturating_sub(s.count()).min(h.count());
                if n > 0 {
                    let _ = s.grow(n);
                }
                self.slots[i] = Some(s);
                self.hand = h.shrink(n);
            }
            (Some(h), Some(s)) => {
                self.slots[i] = Some(h);
                self.hand = Some(s);
            }
        }
    }

    fn partial(&self, i: usize) -> Option<&ItemStack> {
        self.slots[i].as_ref().filter(|s| s.count() < (self.max)(s))
    }
}

/// Indices into `slots` to left-click in order to merge and sort them.
/// Returns an empty list if already sorted or if stacks exceed their max stack size.
pub fn plan(
    slots: &[Option<ItemStack>],
    rank: &dyn Fn(&ItemStack) -> Rank,
    max: &dyn Fn(&ItemStack) -> u32,
) -> Vec<usize> {
    let n = slots.len();
    let mut sim = Sim {
        slots: slots.to_vec(),
        hand: None,
        max,
        clicks: Vec::new(),
    };
    for i in 0..n {
        for j in i + 1..n {
            let Some(s) = sim.partial(i) else {
                break;
            };
            if !sim.partial(j).is_some_and(|t| same_stack_kind(t, s)) {
                continue;
            }
            sim.click(j);
            sim.click(i);
            if sim.hand.is_some() {
                sim.click(j);
            }
        }
    }
    let stacks: Vec<ItemStack> = sim.slots.iter().flatten().cloned().collect();
    let ranks: Vec<Rank> = stacks.iter().map(rank).collect();
    let mut order: Vec<usize> = (0..stacks.len()).collect();
    order.sort_by(|&a, &b| {
        ranks[a]
            .cmp(&ranks[b])
            .then(stacks[b].count().cmp(&stacks[a].count()))
    });
    let target: Vec<Option<ItemStack>> = order
        .iter()
        .map(|&i| Some(stacks[i].clone()))
        .chain(std::iter::repeat(None))
        .take(n)
        .collect();
    for i in 0..n {
        if sim.slots[i] == target[i] {
            continue;
        }
        let Some(j) = (i + 1..n).find(|&j| sim.slots[j] == target[i]) else {
            return Vec::new();
        };
        sim.click(j);
        sim.click(i);
        if sim.hand.is_some() {
            sim.click(j);
        }
    }
    if sim.hand.is_some() || sim.slots != target {
        return Vec::new();
    }
    sim.clicks
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{Identifier, prelude::ItemsHost, testing::FakeHost};

    fn test_host() -> FakeHost {
        let mut host = FakeHost::new();
        let ids = [
            "minecraft:stone",
            "minecraft:dirt",
            "minecraft:diamond_sword",
            "minecraft:ender_pearl",
            "minecraft:zombie_head",
        ]
        .into_iter()
        .map(|s| Identifier::parse(s).unwrap());
        let _ = host.registries.resolve_items(ids);
        host.registries.item_component(
            "minecraft:diamond_sword",
            "minecraft:max_stack_size",
            mod_api::Tag::Int(1),
        );
        host.registries.item_component(
            "minecraft:ender_pearl",
            "minecraft:max_stack_size",
            mod_api::Tag::Int(16),
        );
        host
    }

    fn stack(host: &FakeHost, item: &str, count: u32) -> Option<ItemStack> {
        let id = Identifier::parse(&format!("minecraft:{item}")).unwrap();
        let key = host.item_key(&id).unwrap();
        ItemStack::new(key, count)
    }

    const ORDER: &[&str] = &["stone", "dirt", "diamond_sword", "ender_pearl"];

    #[test]
    fn merges_partial_stacks_then_orders_full_stacks_first() {
        let host = test_host();
        let rank = |s: &ItemStack| -> Rank {
            let full = s.item().id(&host);
            let id = full.trim_start_matches("minecraft:");
            let i = ORDER.iter().position(|o| *o == id).unwrap_or(usize::MAX);
            (i, id.to_owned())
        };
        let max = |s: &ItemStack| -> u32 { host.max_stack_size(s.item()).unwrap_or(64) };
        let slots = vec![
            stack(&host, "ender_pearl", 3),
            None,
            stack(&host, "dirt", 40),
            stack(&host, "stone", 64),
            stack(&host, "dirt", 40),
            stack(&host, "ender_pearl", 15),
            stack(&host, "diamond_sword", 1),
            stack(&host, "zombie_head", 1),
        ];
        let clicks = plan(&slots, &rank, &max);
        let mut sim = Sim {
            slots,
            hand: None,
            max: &max,
            clicks: Vec::new(),
        };
        for i in clicks {
            sim.click(i);
        }
        assert_eq!(sim.hand, None);
        assert_eq!(
            sim.slots,
            vec![
                stack(&host, "stone", 64),
                stack(&host, "dirt", 64),
                stack(&host, "dirt", 16),
                stack(&host, "diamond_sword", 1),
                stack(&host, "ender_pearl", 16),
                stack(&host, "ender_pearl", 2),
                stack(&host, "zombie_head", 1),
                None,
            ]
        );
        assert!(plan(&sim.slots, &rank, &max).is_empty());
    }

    #[test]
    fn empty_and_already_sorted_return_no_clicks() {
        let host = test_host();
        let rank = |s: &ItemStack| -> Rank {
            let full = s.item().id(&host);
            let id = full.trim_start_matches("minecraft:");
            let i = ORDER.iter().position(|o| *o == id).unwrap_or(usize::MAX);
            (i, id.to_owned())
        };
        let max = |s: &ItemStack| -> u32 { host.max_stack_size(s.item()).unwrap_or(64) };
        assert!(plan(&[None, None, None], &rank, &max).is_empty());
        let sorted = vec![stack(&host, "stone", 64), stack(&host, "dirt", 10), None];
        assert!(plan(&sorted, &rank, &max).is_empty());
    }
}
