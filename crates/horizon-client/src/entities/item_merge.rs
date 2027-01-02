use super::{Aabb, ItemEntity, ItemStack, Vec3};
use horizon_items::item_data::StackData;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

const NONE: u32 = u32::MAX;
/// A search that meets more items than this compares fingerprints of their
/// components before the components: every pair of such a pile is searched.
const CROWD: usize = 32;

/// Dropped items by block cell, for `ItemEntity.mergeWithNeighbours`'s
/// search around an item. Holds indexes into the tick's item list as a flat
/// intrusive doubly-linked list per cell, reusing backing buffers across ticks.
#[derive(Default)]
pub struct ItemCells {
    heads: crate::fast_hash::FxHashMap<(i32, i32, i32), u32>,
    next: Vec<u32>,
    // Expiring items leave in join order, often from the tail of a crowded
    // cell. Keep the predecessor so each unlink is constant time.
    prev: Vec<u32>,
    cell_of: Vec<Option<(i32, i32, i32)>>,
    near_scratch: Vec<u32>,
    /// Each item's components and their hash, once a crowded search asked. Holding
    /// the components makes a write to the item's stack copy them, so the same
    /// allocation is still what was hashed.
    prints: Vec<Option<(Arc<StackData>, u64)>>,
    max_half_width: f64,
    max_height: f64,
}
impl ItemCells {
    pub fn new(items: &[ItemEntity]) -> Self {
        let mut cells = Self::default();
        cells.reset(items);
        cells
    }
    /// Rebuild the spatial index for a new tick's `items`, retaining backing
    /// capacities in `heads`, `next`, `cell_of`, and `near_scratch`.
    pub fn reset(&mut self, items: &[ItemEntity]) {
        self.heads.clear();
        self.next.clear();
        self.prev.clear();
        self.cell_of.clear();
        self.near_scratch.clear();
        self.prints.clear();
        self.max_half_width = 0.125;
        self.max_height = 0.25;
        if items.is_empty() {
            if self.next.capacity() > 4096 {
                self.heads.shrink_to_fit();
                self.next.shrink_to_fit();
                self.prev.shrink_to_fit();
                self.cell_of.shrink_to_fit();
                self.near_scratch.shrink_to_fit();
                self.prints.shrink_to_fit();
            }
            return;
        }
        self.next.resize(items.len(), NONE);
        self.prev.resize(items.len(), NONE);
        self.cell_of.resize(items.len(), None);
        for (i, item) in items.iter().enumerate() {
            if item.size_answer.is_some() {
                let [width, height, _] = item.dims();
                self.max_half_width = self.max_half_width.max(f64::from(width) / 2.0);
                self.max_height = self.max_height.max(f64::from(height));
            }
            self.add(i, item.position);
        }
    }
    fn cell(p: Vec3) -> (i32, i32, i32) {
        (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
    }
    fn unlink(&mut self, i: usize, cell: (i32, i32, i32)) {
        let next = std::mem::replace(&mut self.next[i], NONE);
        let prev = std::mem::replace(&mut self.prev[i], NONE);
        if prev != NONE {
            self.next[prev as usize] = next;
        } else if next == NONE {
            self.heads.remove(&cell);
        } else {
            self.heads.insert(cell, next);
        }
        if next != NONE {
            self.prev[next as usize] = prev;
        }
        self.cell_of[i] = None;
    }
    fn add(&mut self, i: usize, at: Vec3) {
        assert!(
            i < NONE as usize,
            "item index exceeds intrusive list sentinel"
        );
        if i >= self.next.len() {
            self.next.resize(i + 1, NONE);
            self.prev.resize(i + 1, NONE);
            self.cell_of.resize(i + 1, None);
        }
        let cell = Self::cell(at);
        if let Some(old_cell) = self.cell_of[i] {
            if old_cell == cell {
                return;
            }
            self.unlink(i, old_cell);
        }
        let head = self.heads.entry(cell).or_insert(NONE);
        if *head != NONE {
            self.prev[*head as usize] = i as u32;
        }
        self.next[i] = *head;
        *head = i as u32;
        self.cell_of[i] = Some(cell);
    }
    /// A hash of item `i`'s components, equal for equal ones; None for a stack
    /// without any.
    fn print(&mut self, i: usize, stack: &ItemStack) -> Option<u64> {
        let data = stack.extra.as_ref()?;
        if i >= self.prints.len() {
            self.prints.resize(i + 1, None);
        }
        if let Some((hashed, print)) = &self.prints[i]
            && Arc::ptr_eq(hashed, data)
        {
            return Some(*print);
        }
        let mut hasher = crate::fast_hash::FxHasher::default();
        data.hash(&mut hasher);
        let print = hasher.finish();
        self.prints[i] = Some((data.clone(), print));
        Some(print)
    }
    pub fn remove(&mut self, i: usize, _at: Vec3) {
        if i >= self.cell_of.len() {
            return;
        }
        if let Some(cell) = self.cell_of[i] {
            self.unlink(i, cell);
        }
    }
    pub fn moved(&mut self, i: usize, from: Vec3, to: Vec3) {
        let to_cell = Self::cell(to);
        let current = self.cell_of.get(i).copied().flatten();
        match current {
            Some(old_cell) if old_cell == to_cell => {}
            Some(old_cell) => {
                self.unlink(i, old_cell);
                self.add(i, to);
            }
            None if Self::cell(from) != to_cell => {
                self.add(i, to);
            }
            None => {}
        }
    }
    /// Gather the items whose cells could hold a box meeting `area`.
    fn near(&self, area: Aabb, out: &mut Vec<u32>) {
        out.clear();
        // The index stores feet, not boxes. Include the largest candidate's reach.
        let (min, max) = (area.min_position(), area.max_position());
        let w = self.max_half_width;
        let (lo, hi) = (
            Self::cell(Vec3::new(min.x - w, min.y - self.max_height, min.z - w)),
            Self::cell(Vec3::new(max.x + w, max.y, max.z + w)),
        );
        let mut visit = |mut cur: u32| {
            while cur != NONE {
                out.push(cur);
                cur = self.next[cur as usize];
            }
        };
        // A single large item can make the query much larger than the occupied grid.
        let volume = (hi.0 - lo.0 + 1) * (hi.1 - lo.1 + 1) * (hi.2 - lo.2 + 1);
        if volume > 64 && volume as usize > self.heads.len() {
            for (&(x, y, z), &head) in &self.heads {
                if (lo.0..=hi.0).contains(&x)
                    && (lo.1..=hi.1).contains(&y)
                    && (lo.2..=hi.2).contains(&z)
                {
                    visit(head);
                }
            }
        } else {
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        if let Some(&head) = self.heads.get(&(x, y, z)) {
                            visit(head);
                        }
                    }
                }
            }
        }
    }
}

fn same_merge_key(this: &ItemEntity, other: &ItemEntity) -> bool {
    this.stack.item == other.stack.item
        && this.stack.damage == other.stack.damage
        && this.target == other.target
}

/// `ItemEntity.mergeWithNeighbours` for `items[i]`. When `age_is_ticked`, it
/// has just moved in its tick (its `age` already counts this tick; vanilla's
/// doesn't yet). Teleport arrivals have not ticked. Each
/// mergeable item whose box meets this one's grown by 0.5 sideways takes this
/// stack or gives it its own, the smaller into the larger
/// (`ItemEntity.tryToMerge`), until this item is used up. An emptied item is
/// marked in `removed`.
pub fn merge_with_neighbours<I>(
    items: &mut I,
    removed: &mut [bool],
    cells: &mut ItemCells,
    i: usize,
    age_is_ticked: bool,
    max_stack: &dyn Fn(&ItemStack) -> u32,
) where
    I: AsRef<[ItemEntity]> + std::ops::IndexMut<usize, Output = ItemEntity> + ?Sized,
{
    let allow = |_: &ItemEntity, _: &ItemEntity| true;
    merge_with_neighbours_if(items, removed, cells, i, age_is_ticked, max_stack, &allow);
}

/// [`merge_with_neighbours`], asking `allow(into, from)` before each merge it would make.
pub fn merge_with_neighbours_if<I>(
    items: &mut I,
    removed: &mut [bool],
    cells: &mut ItemCells,
    i: usize,
    age_is_ticked: bool,
    max_stack: &dyn Fn(&ItemStack) -> u32,
    allow: &dyn Fn(&ItemEntity, &ItemEntity) -> bool,
) where
    I: AsRef<[ItemEntity]> + std::ops::IndexMut<usize, Output = ItemEntity> + ?Sized,
{
    let age = |items: &[ItemEntity], j: usize| {
        if age_is_ticked && j == i && items[j].age != i16::MIN as i32 {
            items[j].age.wrapping_sub(1)
        } else {
            items[j].age
        }
    };
    if removed[i] || !items[i].mergeable(age(items.as_ref(), i), max_stack(&items[i].stack)) {
        return;
    }
    let area = items[i].bounds().inflate(Vec3::new(0.5, 0.0, 0.5));
    let mut near = std::mem::take(&mut cells.near_scratch);
    cells.near(area, &mut near);
    // Keep the original spatial count for the component fingerprint cutoff.
    let count = near.len();
    // Sample before filtering the whole list. In a mostly compatible pile the
    // first successful merge can consume this item, so scanning all keys costs more.
    if count >= 16 {
        // A stack or pickup target can change after the spatial index is built.
        let entries = items.as_ref();
        let compatible = |j: u32| {
            let j = j as usize;
            j != i && !removed[j] && same_merge_key(&entries[i], &entries[j])
        };
        if near[..4].iter().all(|&j| !compatible(j)) {
            near.retain(|&j| compatible(j));
        }
    }
    // Vanilla lists a section's entities in the order they entered it.
    near.sort_unstable();
    let own = if count > CROWD {
        cells.print(i, &items[i].stack)
    } else {
        None
    };
    for &j in &near {
        let j = j as usize;
        if j == i || removed[j] || !items[j].bounds().intersects(area) {
            continue;
        }
        if !same_merge_key(&items[i], &items[j]) {
            continue;
        }
        // Components that hash apart are not equal: nothing else need be asked.
        if let Some(own) = own
            && cells
                .print(j, &items[j].stack)
                .is_some_and(|other| other != own)
        {
            continue;
        }
        // Resolve j's limit once: the mergable check, the fit check below and
        // (when j is the merge target) the room all read the same stack, and
        // nothing in this iteration mutates it before the room is taken, so
        // one `max_stack` call serves all three.
        let other_max = max_stack(&items[j].stack);
        if !items[j].mergeable(age(items.as_ref(), j), other_max) {
            continue;
        }
        // ItemEntity.areMergable: both fit one stack of the same item and components.
        let (this, other) = (&items[i].stack, &items[j].stack);
        if this.count + other.count > other_max || !this.same_item_same_components(other) {
            continue;
        }
        let (to, from) = if other.count < this.count {
            (i, j)
        } else {
            (j, i)
        };
        if !allow(&items[to], &items[from]) {
            continue;
        }
        // ItemEntity.merge(toStack, fromStack, 64).
        // A component limit above 64 permits an overstacked target. Vanilla's
        // signed room then moves the excess back into the source stack.
        let to_max = if to == j {
            other_max
        } else {
            max_stack(&items[to].stack)
        };
        let room = i64::from(to_max.min(64)) - i64::from(items[to].stack.count);
        let moved = room.min(i64::from(items[from].stack.count));
        items[to].stack.count = (i64::from(items[to].stack.count) + moved) as u32;
        items[from].stack.count = (i64::from(items[from].stack.count) - moved) as u32;
        let (delay, from_age, to_age) = (
            items[from].pickup_delay,
            age(items.as_ref(), from),
            age(items.as_ref(), to),
        );
        let to_item = &mut items[to];
        to_item.pickup_delay = to_item.pickup_delay.max(delay);
        // Only the tick caller has already counted this item's next age increment.
        to_item.age = to_age
            .min(from_age)
            .wrapping_add(i32::from(age_is_ticked && to == i));
        if items[from].stack.count == 0 {
            removed[from] = true;
            cells.remove(from, items[from].position);
        }
        if removed[i] {
            break;
        }
    }
    cells.near_scratch = near;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::EntityRandom;
    use crate::fast_hash::FxHashMap;

    #[derive(Default)]
    struct RefItemCells {
        cells: FxHashMap<(i32, i32, i32), Vec<u32>>,
    }
    impl RefItemCells {
        fn new(items: &[ItemEntity]) -> Self {
            let mut cells = Self::default();
            for (i, item) in items.iter().enumerate() {
                cells.add(i, item.position);
            }
            cells
        }
        fn cell(p: Vec3) -> (i32, i32, i32) {
            (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
        }
        fn add(&mut self, i: usize, at: Vec3) {
            self.cells.entry(Self::cell(at)).or_default().push(i as u32);
        }
        fn remove(&mut self, i: usize, at: Vec3) {
            if let Some(list) = self.cells.get_mut(&Self::cell(at)) {
                list.retain(|&j| j as usize != i);
            }
        }
        fn moved(&mut self, i: usize, from: Vec3, to: Vec3) {
            if Self::cell(from) != Self::cell(to) {
                self.remove(i, from);
                self.add(i, to);
            }
        }
        fn near(&self, area: Aabb, out: &mut Vec<u32>) {
            out.clear();
            let (min, max) = (area.min_position(), area.max_position());
            let (lo, hi) = (
                Self::cell(Vec3::new(min.x - 0.125, min.y - 0.25, min.z - 0.125)),
                Self::cell(Vec3::new(max.x + 0.125, max.y, max.z + 0.125)),
            );
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        if let Some(list) = self.cells.get(&(x, y, z)) {
                            out.extend_from_slice(list);
                        }
                    }
                }
            }
            out.sort_unstable();
        }
    }

    fn ref_merge_with_neighbours(
        items: &mut [ItemEntity],
        removed: &mut [bool],
        cells: &mut RefItemCells,
        i: usize,
        age_is_ticked: bool,
        max_stack: &dyn Fn(&ItemStack) -> u32,
    ) {
        let age = |items: &[ItemEntity], j: usize| {
            if age_is_ticked && j == i && items[j].age != i16::MIN as i32 {
                items[j].age.wrapping_sub(1)
            } else {
                items[j].age
            }
        };
        if removed[i] || !items[i].mergeable(age(items, i), max_stack(&items[i].stack)) {
            return;
        }
        let area = items[i].bounds().inflate(Vec3::new(0.5, 0.0, 0.5));
        let mut near = Vec::new();
        cells.near(area, &mut near);
        for j in near {
            let j = j as usize;
            if j == i
                || removed[j]
                || !items[j].bounds().intersects(area)
                || !items[j].mergeable(age(items, j), max_stack(&items[j].stack))
            {
                continue;
            }
            let (this, other) = (&items[i].stack, &items[j].stack);
            if items[i].target != items[j].target
                || this.count + other.count > max_stack(other)
                || !this.same_item_same_components(other)
            {
                continue;
            }
            let (to, from) = if other.count < this.count {
                (i, j)
            } else {
                (j, i)
            };
            let room =
                i64::from(max_stack(&items[to].stack).min(64)) - i64::from(items[to].stack.count);
            let moved = room.min(i64::from(items[from].stack.count));
            items[to].stack.count = (i64::from(items[to].stack.count) + moved) as u32;
            items[from].stack.count = (i64::from(items[from].stack.count) - moved) as u32;
            let (delay, from_age, to_age) =
                (items[from].pickup_delay, age(items, from), age(items, to));
            let to_item = &mut items[to];
            to_item.pickup_delay = to_item.pickup_delay.max(delay);
            to_item.age = to_age
                .min(from_age)
                .wrapping_add(i32::from(age_is_ticked && to == i));
            if items[from].stack.count == 0 {
                removed[from] = true;
                cells.remove(from, items[from].position);
            }
            if removed[i] {
                return;
            }
        }
    }

    fn make_item(id: &str, count: u32, at: Vec3, age: i32, pickup_delay: i64) -> ItemEntity {
        ItemEntity {
            random: EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            id: 0,
            thrower: None,
            target: None,
            stack: ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: std::sync::Arc::from(id),
                count,
                damage: 0,
                extra: None,
            },
            health: 5,
            destroyed: false,
            fire_ticks: 0,
            position: at,
            previous: at,
            velocity: Vec3::ZERO,
            on_ground: true,
            support: Default::default(),
            vertical_collision: false,
            horizontal_collision: false,
            age,
            pickup_delay,
            bob_offset: 0.0,
            ticks: age.max(0) as u32,
            needs_sync: false,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            size_answer: None,
            last_move: None,
        }
    }

    fn make_clustered_items(n: usize) -> Vec<ItemEntity> {
        let kinds = [
            "minecraft:cobblestone",
            "minecraft:sand",
            "minecraft:gravel",
            "minecraft:dirt",
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_u32 = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as u32
        };
        (0..n)
            .map(|i| {
                let cx = (next_u32() % 8) as i32 - 4;
                let cy = 64 + (next_u32() % 2) as i32;
                let cz = (next_u32() % 8) as i32 - 4;
                let fx = f64::from(next_u32() % 1000) / 1000.0;
                let fy = f64::from(next_u32() % 1000) / 1000.0;
                let fz = f64::from(next_u32() % 1000) / 1000.0;
                let kind = kinds[(next_u32() as usize) % kinds.len()];
                let count = 1 + (next_u32() % 12);
                let age = 1 + (next_u32() % 500) as i32;
                let delay = i64::from(next_u32() % 20);
                let mut it = make_item(
                    kind,
                    count,
                    Vec3::new(f64::from(cx) + fx, f64::from(cy) + fy, f64::from(cz) + fz),
                    age,
                    delay,
                );
                it.id = i as u32 + 1;
                it
            })
            .collect()
    }

    #[test]
    fn oversized_items_merge_across_distant_position_cells() {
        let mut items = [1.0, 8.0].map(|x| {
            let mut item = make_item("minecraft:stone", 1, Vec3::new(x, 64.0, 0.0), 0, 0);
            item.size_answer = Some(crate::pose::SizeAnswer {
                pose: mod_api::Pose::Standing,
                vanilla: item.vanilla_dims(),
                size: Some([8.0, 0.25, 0.2]),
            });
            item
        });
        let mut cells = ItemCells::new(&items);
        let mut removed = [false; 2];
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, false, &|_| 64);
        assert_eq!(removed, [true, false]);
        assert_eq!(items[1].stack.count, 2);
    }

    #[test]
    fn a_merge_uses_live_stack_and_target_in_candidate_order() {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let target = Some([0, 0, 0, 1]);
        let mut items: [ItemEntity; 16] = std::array::from_fn(|i| {
            let id = match i {
                1 => "stone",
                5 => "minecraft:sand",
                0..=6 => "minecraft:stone",
                _ => "minecraft:gravel",
            };
            let mut item = make_item(id, 1, at, 0, 0);
            item.target = target;
            item
        });
        items[2].stack.damage = 1;
        let mut removed = [false; 16];
        let mut cells = ItemCells::new(&items);

        items[3].target = None;
        removed[4] = true;
        items[5].stack.item = "minecraft:stone".into();
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, false, &|_| 64);

        assert_eq!(removed, std::array::from_fn(|i| matches!(i, 0 | 4)));
        assert_eq!(
            items.map(|item| item.stack.count),
            [0, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]
        );
    }
    #[test]
    fn intrusive_item_cells_matches_reference_across_moves_removals_and_merges() {
        let base = make_clustered_items(200);
        let mut fast_items = base.clone();
        let mut ref_items = base;
        let mut fast_cells = ItemCells::new(&fast_items);
        let mut ref_cells = RefItemCells::new(&ref_items);

        let mut fast_near = Vec::new();
        let mut ref_near = Vec::new();

        // 1. Initial spatial queries match bit-for-bit.
        for item in &fast_items {
            let area = item.bounds().inflate(Vec3::new(0.5, 0.0, 0.5));
            fast_cells.near(area, &mut fast_near);
            fast_near.sort_unstable();
            ref_cells.near(area, &mut ref_near);
            assert_eq!(fast_near, ref_near);
        }

        // 2. Move a subset across cell boundaries (including head/middle/tail/solo cells).
        for i in (0..fast_items.len()).step_by(3) {
            let from = fast_items[i].position;
            let to = Vec3::new(from.x + 1.35, from.y - 0.6, from.z - 1.25);
            fast_items[i].position = to;
            ref_items[i].position = to;
            fast_cells.moved(i, from, to);
            ref_cells.moved(i, from, to);
        }
        for item in &fast_items {
            let area = item.bounds().inflate(Vec3::new(0.5, 0.0, 0.5));
            fast_cells.near(area, &mut fast_near);
            fast_near.sort_unstable();
            ref_cells.near(area, &mut ref_near);
            assert_eq!(fast_near, ref_near);
        }

        // 3. Remove a subset (including repeated removal of an already-removed item).
        let mut fast_removed = vec![false; fast_items.len()];
        let mut ref_removed = vec![false; ref_items.len()];
        for i in (0..fast_items.len()).step_by(7) {
            fast_removed[i] = true;
            ref_removed[i] = true;
            fast_cells.remove(i, fast_items[i].position);
            ref_cells.remove(i, ref_items[i].position);
        }
        // Removing an already-removed item must be a safe no-op.
        fast_cells.remove(0, fast_items[0].position);
        ref_cells.remove(0, ref_items[0].position);

        for item in &fast_items {
            let area = item.bounds().inflate(Vec3::new(0.5, 0.0, 0.5));
            fast_cells.near(area, &mut fast_near);
            fast_near.sort_unstable();
            ref_cells.near(area, &mut ref_near);
            assert_eq!(fast_near, ref_near);
        }

        // 4. Full merge pass produces bit-exact identical results.
        let max_stack = |_: &ItemStack| 64u32;
        for i in 0..fast_items.len() {
            merge_with_neighbours(
                &mut fast_items,
                &mut fast_removed,
                &mut fast_cells,
                i,
                true,
                &max_stack,
            );
            ref_merge_with_neighbours(
                &mut ref_items,
                &mut ref_removed,
                &mut ref_cells,
                i,
                true,
                &max_stack,
            );
        }

        assert_eq!(fast_removed, ref_removed);
        for (a, b) in fast_items.iter().zip(ref_items.iter()) {
            assert_eq!(a.stack.count, b.stack.count);
            assert_eq!(a.age, b.age);
            assert_eq!(a.pickup_delay, b.pickup_delay);
            assert_eq!(a.position, b.position);
        }
    }

    #[test]
    fn reset_and_merge_steady_state_reuses_all_backing_buffers() {
        let template = make_clustered_items(600);
        let max_stack = |_: &ItemStack| 64u32;
        let mut cells = ItemCells::default();

        // Warm-up tick to size heads, next, and near_scratch.
        {
            let mut items = template.clone();
            let mut removed = vec![false; items.len()];
            cells.reset(&items);
            for i in 0..items.len() {
                merge_with_neighbours(&mut items, &mut removed, &mut cells, i, true, &max_stack);
            }
        }

        let heads_cap = cells.heads.capacity();
        let next_cap = cells.next.capacity();
        let next_ptr = cells.next.as_ptr();
        let cell_of_cap = cells.cell_of.capacity();
        let cell_of_ptr = cells.cell_of.as_ptr();
        let near_cap = cells.near_scratch.capacity();
        let near_ptr = cells.near_scratch.as_ptr();
        assert!(heads_cap > 0);
        assert!(next_cap >= 600);
        assert!(cell_of_cap >= 600);
        assert!(near_cap > 0);

        // Steady-state ticks: zero reallocations in heads, next, cell_of, or near_scratch.
        for _ in 0..20 {
            let mut items = template.clone();
            let mut removed = vec![false; items.len()];
            cells.reset(&items);
            for i in 0..items.len() {
                merge_with_neighbours(&mut items, &mut removed, &mut cells, i, true, &max_stack);
            }
            assert_eq!(cells.heads.capacity(), heads_cap);
            assert_eq!(cells.next.capacity(), next_cap);
            assert_eq!(cells.next.as_ptr(), next_ptr);
            assert_eq!(cells.cell_of.capacity(), cell_of_cap);
            assert_eq!(cells.cell_of.as_ptr(), cell_of_ptr);
            assert_eq!(cells.near_scratch.capacity(), near_cap);
            assert_eq!(cells.near_scratch.as_ptr(), near_ptr);
        }
    }

    /// A pile large enough to be searched by component hashes merges what its
    /// components say: the equal pair, and a stack rewritten after it was hashed.
    #[test]
    fn a_crowded_pile_merges_by_the_components_as_they_are_now() {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let data = |stack: &mut ItemStack, n| {
            stack.data_mut().set_other(
                "minecraft:custom_data",
                Some(horizon_core::nbt::Tag::Int(n)),
            );
        };
        let mut items: Vec<ItemEntity> = (0..40)
            .map(|i| {
                let mut item = make_item("minecraft:stone", 1, at, 0, 0);
                data(&mut item.stack, if i == 39 { 0 } else { i });
                item
            })
            .collect();
        let mut removed = vec![false; items.len()];
        let mut cells = ItemCells::new(&items);
        let max_stack = |_: &ItemStack| 64u32;
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &max_stack);
        assert_eq!((removed[0], items[39].stack.count), (true, 2));
        assert_eq!(removed.iter().filter(|&&gone| gone).count(), 1);

        data(&mut items[39].stack, 1);
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 1, true, &max_stack);
        assert_eq!((removed[1], items[39].stack.count), (true, 3));
        assert_eq!(removed.iter().filter(|&&gone| gone).count(), 2);
    }

    #[test]
    fn moved_after_untracked_teleport_cannot_create_self_loop() {
        let mut item = ItemEntity::new(
            1,
            ItemStack::new("minecraft:stone", 1),
            Vec3::new(0.99, 64.0, 0.5),
            Vec3::ZERO,
            0.0,
        );
        let mut cells = ItemCells::new(&[item.clone()]);

        // Simulate a per-item hook teleporting the item to cell (1, 64, 0) without updating
        // `cells`, followed by physics moving it back into its original cell (0, 64, 0).
        let teleported = Vec3::new(1.01, 64.0, 0.5);
        item.position = Vec3::new(0.91, 64.0, 0.5);
        cells.moved(0, teleported, item.position);

        let mut out = Vec::new();
        cells.near(item.bounds().inflate(Vec3::new(0.5, 0.0, 0.5)), &mut out);
        assert_eq!(out, vec![0]);

        // Also verify moving to a third cell unlinks the actual indexed cell cleanly.
        let far = Vec3::new(2.5, 64.0, 0.5);
        cells.moved(0, teleported, far);
        item.position = far;
        cells.near(item.bounds().inflate(Vec3::new(0.5, 0.0, 0.5)), &mut out);
        assert_eq!(out, vec![0]);
    }
}
