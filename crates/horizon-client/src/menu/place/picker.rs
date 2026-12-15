//! Shared augmenting-path recipe assignment.
/// `StackedContents.RecipePicker`: augmenting paths over item-ingredient pairs.
#[derive(Default, Debug)]
pub(in crate::menu) struct Picker {
    ingredient_count: usize,
    /// Indices into the stacked keys of the items any ingredient accepts.
    items: Vec<usize>,
    /// Working counts for each candidate in `items` (parallel to `items`).
    item_amounts: Vec<i32>,
    limits: Vec<i32>,
    assigned: Vec<bool>,
    satisfied: Vec<bool>,
    visited_ingredient: Vec<bool>,
    visited_item: Vec<bool>,
    path: Vec<usize>,
}

impl Picker {
    /// Compatibility and per-cell stack caps are computed once, before matching.
    /// Candidate identities are caller-owned: item holders for vanilla, exact
    /// component-equal stack classes for predicate-sensitive mod placement.
    pub(in crate::menu) fn new(
        amounts: &[i32],
        ingredient_count: usize,
        limit: impl FnMut(usize, usize) -> i32,
    ) -> Self {
        let mut picker = Self::default();
        picker.prepare(amounts, ingredient_count, limit);
        picker
    }
    /// Reinitializes all buffers in place for a new match, reusing existing
    /// vector capacities across calls.
    pub(in crate::menu) fn prepare(
        &mut self,
        amounts: &[i32],
        ingredient_count: usize,
        mut limit: impl FnMut(usize, usize) -> i32,
    ) {
        self.ingredient_count = ingredient_count;
        self.items.clear();
        self.item_amounts.clear();
        self.limits.clear();
        for (candidate, &count) in amounts.iter().enumerate() {
            if count <= 0 {
                continue;
            }
            let start = self.limits.len();
            let mut any = false;
            for g in 0..ingredient_count {
                let cap = limit(candidate, g);
                any |= cap > 0;
                self.limits.push(cap);
            }
            if any {
                self.items.push(candidate);
                self.item_amounts.push(count);
            } else {
                self.limits.truncate(start);
            }
        }
        let (ni, nt) = (ingredient_count, self.items.len());
        self.assigned.clear();
        self.assigned.resize(ni * nt, false);
        self.satisfied.clear();
        self.satisfied.resize(ni, false);
        self.visited_ingredient.clear();
        self.visited_ingredient.resize(ni, false);
        self.visited_item.clear();
        self.visited_item.resize(nt, false);
        self.path.clear();
    }
    fn upper_bound(&self) -> i32 {
        (0..self.ingredient_count)
            .map(|g| {
                (0..self.items.len())
                    .map(|t| self.item_amounts[t].min(self.limits[self.at(t, g)]))
                    .max()
                    .unwrap_or(0)
            })
            .min()
            .unwrap_or(i32::MAX)
    }
    fn at(&self, item: usize, ingredient: usize) -> usize {
        item * self.ingredient_count + ingredient
    }
    fn clear_visited(&mut self) {
        self.visited_ingredient.fill(false);
        self.visited_item.fill(false);
    }
    pub(in crate::menu) fn try_pick(
        &mut self,
        capacity: i32,
        output: Option<&mut Vec<usize>>,
    ) -> bool {
        self.try_pick_with_missing(capacity, output, None)
    }
    /// Like `try_pick`, and when the matching fails, appends the indices of
    /// the unsatisfied ingredients to `missing`.
    pub(in crate::menu) fn try_pick_with_missing(
        &mut self,
        capacity: i32,
        mut output: Option<&mut Vec<usize>>,
        mut missing: Option<&mut Vec<usize>>,
    ) -> bool {
        if capacity <= 0 {
            return true;
        }
        let mut satisfied_count = 0;
        loop {
            if !self.try_assigning_new_item(capacity) {
                let valid = satisfied_count == self.ingredient_count;
                let has_output = valid && output.is_some();
                if !valid && let Some(unfilled) = missing.as_deref_mut() {
                    unfilled.extend((0..self.ingredient_count).filter(|&g| !self.satisfied[g]));
                }
                self.clear_visited();
                self.satisfied.fill(false);
                for g in 0..self.ingredient_count {
                    for t in 0..self.items.len() {
                        let at = self.at(t, g);
                        if self.assigned[at] {
                            self.assigned[at] = false;
                            self.item_amounts[t] += capacity;
                            if has_output && let Some(out) = output.as_deref_mut() {
                                out.push(self.items[t]);
                            }
                            break;
                        }
                    }
                }
                return valid;
            }
            let start_item = self.path[0];
            self.item_amounts[start_item] -= capacity;
            let last_ingredient = self.path[self.path.len() - 1];
            self.satisfied[last_ingredient] = true;
            satisfied_count += 1;
            for i in 0..self.path.len() - 1 {
                if i & 1 == 0 {
                    let at = self.at(self.path[i], self.path[i + 1]);
                    self.assigned[at] = true;
                } else {
                    let at = self.at(self.path[i + 1], self.path[i]);
                    self.assigned[at] = false;
                }
            }
        }
    }
    fn try_assigning_new_item(&mut self, capacity: i32) -> bool {
        self.clear_visited();
        for t in 0..self.items.len() {
            if self.item_amounts[t] >= capacity && self.find_path(t, capacity) {
                return true;
            }
        }
        false
    }
    fn find_path(&mut self, start: usize, capacity: i32) -> bool {
        self.path.clear();
        self.visited_item[start] = true;
        self.path.push(start);
        while !self.path.is_empty() {
            let len = self.path.len();
            if (len - 1) & 1 == 0 {
                let item = self.path[len - 1];
                for g in 0..self.ingredient_count {
                    let at = self.at(item, g);
                    if !self.visited_ingredient[g]
                        && self.limits[at] >= capacity
                        && !self.assigned[at]
                    {
                        self.visited_ingredient[g] = true;
                        self.path.push(g);
                        break;
                    }
                }
            } else {
                let ingredient = self.path[len - 1];
                if !self.satisfied[ingredient] {
                    return true;
                }
                for t in 0..self.items.len() {
                    if !self.visited_item[t] && self.assigned[self.at(t, ingredient)] {
                        self.visited_item[t] = true;
                        self.path.push(t);
                        break;
                    }
                }
            }
            if self.path.len() == len {
                self.path.pop();
            }
        }
        false
    }
    pub(in crate::menu) fn try_pick_all(
        &mut self,
        max_size: i32,
        output: Option<&mut Vec<usize>>,
    ) -> i32 {
        let mut min = 0i32;
        // Java int arithmetic: an empty ingredient list overflows as vanilla does.
        let mut max = max_size.min(self.upper_bound()).wrapping_add(1);
        loop {
            let mid = min.wrapping_add(max) / 2;
            if self.try_pick(mid, None) {
                if max.wrapping_sub(min) <= 1 {
                    if mid > 0 {
                        self.try_pick(mid, output);
                    }
                    return mid;
                }
                min = mid;
            } else {
                max = mid;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flexible_role_reassigns_its_only_restricted_candidate() {
        let amounts = [1, 1];
        let mut picker = Picker::new(&amounts, 2, |candidate, role| {
            if candidate == 0 || role == 0 {
                i32::MAX
            } else {
                0
            }
        });
        let mut selected = Vec::new();
        assert!(picker.try_pick(1, Some(&mut selected)));
        assert_eq!(selected, vec![1, 0]);
        assert_eq!(amounts, [1, 1]);
    }
    #[test]
    fn same_item_component_classes_are_not_pooled_into_one_cell() {
        let amounts = [1, 1];
        let mut picker = Picker::new(&amounts, 1, |_, _| 64);
        assert!(!picker.try_pick(2, None));
        assert!(picker.try_pick(1, None));
    }
    #[test]
    fn maximum_respects_candidate_specific_slot_caps() {
        let amounts = [64, 64];
        let mut picker = Picker::new(&amounts, 2, |candidate, role| {
            if candidate == role {
                if role == 0 { 5 } else { 64 }
            } else {
                0
            }
        });
        let mut selected = Vec::new();
        assert_eq!(picker.try_pick_all(64, Some(&mut selected)), 5);
        assert_eq!(selected, vec![0, 1]);
        assert_eq!(amounts, [64, 64]);
    }
    #[test]
    fn capped_assignment_matches_exhaustive_two_role_oracle() {
        for encoded in 0..256usize {
            let limits = [
                encoded & 3,
                (encoded >> 2) & 3,
                (encoded >> 4) & 3,
                (encoded >> 6) & 3,
            ];
            let expected = (1..=3)
                .filter(|amount| {
                    (0..2).any(|first| {
                        (0..2).any(|second| {
                            limits[first * 2] >= *amount
                                && limits[second * 2 + 1] >= *amount
                                && (0..2).all(|candidate| {
                                    usize::from(first == candidate) * amount
                                        + usize::from(second == candidate) * amount
                                        <= [2, 3][candidate]
                                })
                        })
                    })
                })
                .max()
                .unwrap_or(0);
            let amounts = [2, 3];
            let mut picker = Picker::new(&amounts, 2, |candidate, role| {
                limits[candidate * 2 + role] as i32
            });
            assert_eq!(
                picker.try_pick_all(3, None),
                expected as i32,
                "limits {limits:?}"
            );
            assert_eq!(amounts, [2, 3]);
        }
    }
}
