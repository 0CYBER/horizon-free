//! Vanilla's `net.minecraft.world.level.pathfinder.BinaryHeap`: a min-heap over
//! node indices whose `upHeap` / `downHeap` tie-breaking matches Java's
//! `BinaryHeap` (strict `<` in `upHeap`, right child preferred on equal child
//! costs in `downHeap`).

/// A node stored in vanilla's [`BinaryHeap`] (`net.minecraft.world.level.pathfinder.Node`).
pub trait HeapNode {
    fn heap_idx(&self) -> i32;
    fn set_heap_idx(&mut self, idx: i32);
    fn f_cost(&self) -> f32;
    fn set_f_cost(&mut self, cost: f32);
}

#[derive(Clone, Debug, Default)]
pub struct BinaryHeap {
    heap: Vec<u32>,
}

impl BinaryHeap {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            heap: Vec::with_capacity(capacity),
        }
    }

    pub fn clear(&mut self) {
        self.heap.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    pub fn insert<N: HeapNode>(&mut self, nodes: &mut [N], n: u32) {
        debug_assert!(nodes[n as usize].heap_idx() < 0, "OW KNOWS!");
        let i = self.heap.len();
        self.heap.push(n);
        nodes[n as usize].set_heap_idx(i as i32);
        self.up_heap(nodes, i);
    }

    pub fn pop<N: HeapNode>(&mut self, nodes: &mut [N]) -> u32 {
        let popped = self.heap[0];
        let last = self.heap.pop().unwrap_or(popped);
        if !self.heap.is_empty() {
            self.heap[0] = last;
            nodes[last as usize].set_heap_idx(0);
            self.down_heap(nodes, 0);
        }
        nodes[popped as usize].set_heap_idx(-1);
        popped
    }

    pub fn change_cost<N: HeapNode>(&mut self, nodes: &mut [N], n: u32, cost: f32) {
        let old = nodes[n as usize].f_cost();
        nodes[n as usize].set_f_cost(cost);
        let i = nodes[n as usize].heap_idx() as usize;
        if cost < old {
            self.up_heap(nodes, i);
        } else {
            self.down_heap(nodes, i);
        }
    }

    fn up_heap<N: HeapNode>(&mut self, nodes: &mut [N], mut i: usize) {
        let node = self.heap[i];
        let cost = nodes[node as usize].f_cost();
        while i > 0 {
            let parent_i = (i - 1) >> 1;
            let parent = self.heap[parent_i];
            if cost >= nodes[parent as usize].f_cost() {
                break;
            }
            self.heap[i] = parent;
            nodes[parent as usize].set_heap_idx(i as i32);
            i = parent_i;
        }
        self.heap[i] = node;
        nodes[node as usize].set_heap_idx(i as i32);
    }

    fn down_heap<N: HeapNode>(&mut self, nodes: &mut [N], mut i: usize) {
        let node = self.heap[i];
        let cost = nodes[node as usize].f_cost();
        let size = self.heap.len();
        loop {
            let left_i = 1 + (i << 1);
            let right_i = left_i + 1;
            if left_i >= size {
                break;
            }
            let left = self.heap[left_i];
            let left_cost = nodes[left as usize].f_cost();
            let (right, right_cost) = if right_i >= size {
                (u32::MAX, f32::INFINITY)
            } else {
                let r = self.heap[right_i];
                (r, nodes[r as usize].f_cost())
            };
            if left_cost < right_cost {
                if left_cost >= cost {
                    break;
                }
                self.heap[i] = left;
                nodes[left as usize].set_heap_idx(i as i32);
                i = left_i;
            } else {
                if right_cost >= cost {
                    break;
                }
                self.heap[i] = right;
                nodes[right as usize].set_heap_idx(i as i32);
                i = right_i;
            }
        }
        self.heap[i] = node;
        nodes[node as usize].set_heap_idx(i as i32);
    }
}
