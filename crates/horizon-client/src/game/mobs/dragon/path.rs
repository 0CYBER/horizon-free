//! `EnderDragon.findPath`: A* over the 24-node adjacency graph using vanilla's
//! `BinaryHeap` ordering.

use super::{ADJACENCY, Path};
use horizon_client::mobs::path::{BinaryHeap, HeapNode};

#[derive(Clone, Copy)]
struct DragonPathNode {
    heap_idx: i32,
    g: f32,
    h: f32,
    f: f32,
    came_from: usize,
    closed: bool,
}

impl HeapNode for DragonPathNode {
    fn heap_idx(&self) -> i32 {
        self.heap_idx
    }
    fn set_heap_idx(&mut self, idx: i32) {
        self.heap_idx = idx;
    }
    fn f_cost(&self) -> f32 {
        self.f
    }
    fn set_f_cost(&mut self, cost: f32) {
        self.f = cost;
    }
}

/// `EnderDragon.findPath`: A* over the 24-node adjacency graph using vanilla's
/// `BinaryHeap` ordering, optionally ending at `last`.
pub(super) fn find_dragon_path(
    nodes: &[[i32; 3]; 24],
    min: usize,
    from: usize,
    to: usize,
    last: Option<[i32; 3]>,
) -> Option<Path> {
    let dist = |a: [i32; 3], b: [i32; 3]| {
        let (dx, dy, dz) = (
            (b[0] - a[0]) as f32,
            (b[1] - a[1]) as f32,
            (b[2] - a[2]) as f32,
        );
        (dx * dx + dy * dy + dz * dz).sqrt()
    };
    let mut state = [DragonPathNode {
        heap_idx: -1,
        g: 0.0,
        h: 0.0,
        f: 0.0,
        came_from: usize::MAX,
        closed: false,
    }; 24];
    state[from].g = 0.0;
    state[from].h = dist(nodes[from], nodes[to]);
    state[from].f = state[from].h;
    let mut open = BinaryHeap::with_capacity(24);
    open.insert(&mut state, from as u32);
    let mut closest = from;
    while !open.is_empty() {
        let cur = open.pop(&mut state) as usize;
        if cur == to {
            closest = to;
            break;
        }
        if dist(nodes[cur], nodes[to]) < dist(nodes[closest], nodes[to]) {
            closest = cur;
        }
        state[cur].closed = true;
        for i in min..24 {
            if ADJACENCY[cur] & (1 << i) != 0 && !state[i].closed {
                let tentative = state[cur].g + dist(nodes[cur], nodes[i]);
                let in_open = state[i].heap_idx >= 0;
                if !in_open || tentative < state[i].g {
                    state[i].came_from = cur;
                    state[i].g = tentative;
                    state[i].h = dist(nodes[i], nodes[to]);
                    let f = state[i].g + state[i].h;
                    if in_open {
                        open.change_cost(&mut state, i as u32, f);
                    } else {
                        state[i].f = f;
                        open.insert(&mut state, i as u32);
                    }
                }
            }
        }
    }
    if closest == from && from != to {
        return None;
    }
    let mut list = vec![nodes[closest]];
    let mut n = closest;
    while state[n].came_from != usize::MAX {
        n = state[n].came_from;
        list.insert(0, nodes[n]);
    }
    if let Some(l) = last {
        list.push(l);
    }
    Some(Path {
        nodes: list,
        next: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On symmetric dragon rings, nodes 21/22 and 20/23 produce equal A* `f`
    /// scores when routing across the island (15 -> 19). Vanilla's `BinaryHeap`
    /// breaks those ties via `upHeap` (strict `<`) and `downHeap` (right child
    /// on equal children), taking `[15, 21, 20, 19]` rather than
    /// `[15, 22, 23, 19]`, which a linear `min_by` + `swap_remove` scan picks.
    #[test]
    fn dragon_path_ties_follow_vanilla_binary_heap_order() {
        let cols = [
            (60, 0),
            (52, 30),
            (30, 52),
            (0, 60),
            (-30, 52),
            (-52, 30),
            (-60, 0),
            (-52, -30),
            (-30, -52),
            (0, -60),
            (30, -52),
            (52, -30),
            (40, 0),
            (28, 28),
            (0, 40),
            (-28, 28),
            (-40, 0),
            (-28, -28),
            (0, -40),
            (28, -28),
            (20, 0),
            (0, 20),
            (-20, 0),
            (0, -20),
        ];
        let nodes: [[i32; 3]; 24] = std::array::from_fn(|i| {
            let (x, z) = cols[i];
            let y = if (12..20).contains(&i) { 83 } else { 73 };
            [x, y, z]
        });

        let path = find_dragon_path(&nodes, 0, 15, 19, None).expect("path exists");
        assert_eq!(
            path.nodes,
            vec![nodes[15], nodes[21], nodes[20], nodes[19]],
            "equal-score dragon path ties must follow vanilla BinaryHeap order"
        );

        let reverse = find_dragon_path(&nodes, 0, 19, 15, None).expect("reverse path exists");
        assert_eq!(
            reverse.nodes,
            vec![nodes[19], nodes[20], nodes[21], nodes[15]],
            "reverse symmetric route must also follow vanilla BinaryHeap order"
        );
    }
}
