//! Kinetic networks (arismoko/horizon#23627): the rotation propagation
//! Create-style mods build on — shafts and cogwheels transmitting a signed
//! speed through adjacent blocks, with a per-network stress budget.
//!
//! A network is a set of [`KineticNode`]s at block positions in one level.
//! [`KineticGraph`] holds the nodes and resolves the component at a
//! position: [speed](KineticInfo::signed_speed_rpm) is carried from every
//! generating node (a motor, a hand crank, a water wheel — a block whose
//! handler says [`generating`](KineticNode::generating)), straight through
//! shafts, and negated (times the cog's
//! [speed factor](KineticNode::with_speed_factor)) across a cog mesh. A
//! network whose consumers' [stress impact](KineticNode::consuming) exceeds
//! its generated [stress capacity](KineticNode::generating) stalls at
//! speed 0, as does one fed by sources that disagree about the speed at
//! some block (a conflict), or one whose transmission overflows a float.
//!
//! Reach a network from the world with [`kinetic_info_at`]: it walks the
//! [`KINETIC`] capability from a position and resolves the component it
//! finds. That walk costs one capability lookup per block per call; a mod
//! with a large network should instead keep a [`KineticGraph`] in its
//! block-entity Part state, rebuild it from the capability when its blocks
//! change (the `block_changed_by` hook) or on a coarse timer in
//! `level_tick_post`, and read speeds from the graph. Inserting and
//! removing nodes is exactly breaking and reconnecting: [`remove`](KineticGraph::remove)
//! on the broken block splits the network, and the next resolution sees
//! the two sides separately.
//!
//! Animated block parts (a rotating shaft or cog rendered by a block
//! entity renderer) advance their angle from the resolved signed speed
//! with [`advance_angle`], or [`KineticInfo::advanced_angle`] under the
//! `block_entity_submit` hook's partial tick.
//!
//! Out of scope here, by design: gearboxes, clutches, belts and other
//! Create transmission blocks (a mod models one as a node whose handler
//! answers a speed factor or no node at all while disengaged);
//! contraptions, which need moving multi-block entities beyond this
//! graph; and carrying speeds to the client — the capability and the
//! resolver are server-side like the other block capabilities, so a
//! client renderer reads a speed its mod synced into the block entity
//! itself.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{CapabilityKey, Direction, LevelRef, ServerHost};

/// How a kinetic node transmits rotation to its neighbours (Create's shaft
/// and cogwheel). The axis is the node's own rotation axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum KineticKind {
    /// A shaft: carries rotation straight along its axis, and drives a
    /// cog it meshes with from the side or through the cog's axle.
    Shaft,
    /// A cogwheel: meshes with perpendicular neighbours, negating the
    /// speed across the mesh and scaling it by the ratio of the two
    /// cogs' [speed factors](KineticNode::with_speed_factor), and
    /// carries rotation straight along its own axle.
    Cog,
}

/// One block's part in a kinetic network: its rotation axis and kind, the
/// speed and stress capacity it generates (0 when it generates nothing),
/// the stress it consumes, and — for a cog — the factor a mesh multiplies
/// speed by. Build with [`shaft`](KineticNode::shaft) or
/// [`cog`](KineticNode::cog), then [`generating`](KineticNode::generating)
/// and [`consuming`](KineticNode::consuming). Speeds are in revolutions
/// per minute, signed about the node's axis (positive toward `East`,
/// `Up` or `South`); stress values are in Create's stress units. Values
/// are expected to be finite; a non-finite or non-positive speed factor
/// reads as 1, and non-finite generated speed, capacity and impact read
/// as 0.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct KineticNode {
    /// The rotation axis, as the signed direction speed is positive toward.
    pub axis: Direction,
    /// Shaft or cog.
    pub kind: KineticKind,
    /// Signed revolutions per minute generated here; 0 generates nothing.
    pub generated_speed_rpm: f32,
    /// Stress capacity generated here, spent by the network's consumers.
    pub stress_capacity: f32,
    /// Stress impact consumed here.
    pub stress_impact: f32,
    /// A cog's mesh factor: crossing a mesh into this cog multiplies the
    /// incoming speed by this factor divided by the other block's factor
    /// (1 for equal cogs; a factor of 2 here turns this cog twice as fast
    /// as a shaft meshing it, and the shaft turns at half this cog's speed
    /// when the cog drives it). Ignored on shafts.
    pub speed_factor: f32,
}

impl KineticNode {
    /// A plain shaft on `axis`.
    pub const fn shaft(axis: Direction) -> Self {
        Self {
            axis,
            kind: KineticKind::Shaft,
            generated_speed_rpm: 0.0,
            stress_capacity: 0.0,
            stress_impact: 0.0,
            speed_factor: 1.0,
        }
    }

    /// A plain cogwheel on `axis`, meshing 1:1.
    pub const fn cog(axis: Direction) -> Self {
        Self {
            axis,
            kind: KineticKind::Cog,
            generated_speed_rpm: 0.0,
            stress_capacity: 0.0,
            stress_impact: 0.0,
            speed_factor: 1.0,
        }
    }

    /// This node generates `speed_rpm` (signed; negative runs the network
    /// in reverse) with `stress_capacity` of stress capacity: a motor, a
    /// hand crank, a water wheel.
    pub fn generating(mut self, speed_rpm: f32, stress_capacity: f32) -> Self {
        self.generated_speed_rpm = speed_rpm;
        self.stress_capacity = stress_capacity;
        self
    }

    /// This node consumes `stress_impact` of stress while its network
    /// turns: a millstone, a press, a pump.
    pub fn consuming(mut self, stress_impact: f32) -> Self {
        self.stress_impact = stress_impact;
        self
    }

    /// A cog meshing at `factor` times its incoming speed (see
    /// [speed_factor](KineticNode::speed_factor)).
    pub fn with_speed_factor(mut self, factor: f32) -> Self {
        self.speed_factor = factor;
        self
    }

    /// Whether this node generates rotation (a non-zero finite generated
    /// speed).
    pub fn is_source(&self) -> bool {
        self.generated_speed_rpm != 0.0 && self.generated_speed_rpm.is_finite()
    }

    /// The mesh factor that applies across a cog mesh at this node: a
    /// cog's [speed_factor](KineticNode::speed_factor) when it is finite
    /// and positive, else 1 — and always 1 for a shaft.
    pub fn effective_factor(&self) -> f32 {
        if self.kind == KineticKind::Cog && self.speed_factor.is_finite() && self.speed_factor > 0.0
        {
            self.speed_factor
        } else {
            1.0
        }
    }
}

/// The axis line a direction lies on: 0 for X, 1 for Y, 2 for Z.
const fn axis_line(direction: Direction) -> u8 {
    match direction {
        Direction::East | Direction::West => 0,
        Direction::Up | Direction::Down => 1,
        Direction::North | Direction::South => 2,
    }
}

/// +1 toward a direction speed is positive along, -1 against it.
const fn axis_sign(direction: Direction) -> f32 {
    match direction {
        Direction::East | Direction::Up | Direction::South => 1.0,
        Direction::West | Direction::Down | Direction::North => -1.0,
    }
}

/// The axis line of a unit step, or `None` when the step is not a single
/// block step along one axis.
fn step_line(step: [i32; 3]) -> Option<u8> {
    let mut line = None;
    for (axis, component) in step.iter().enumerate() {
        match component {
            0 => {}
            1 | -1 if line.is_none() => line = Some(axis as u8),
            _ => return None,
        }
    }
    line
}

/// Whether the nodes at the ends of `step` (from the first to the second)
/// transmit rotation to each other. Colinear neighbours on one axis line
/// connect shaft-to-shaft and shaft-to-cog-axle, but two cogs on one line
/// face each other without meshing. Across perpendicular axes a shaft
/// drives a cog from any side but the cog's axle faces, and two cogs mesh
/// only along the third axis, perpendicular to both.
fn connects(a: &KineticNode, b: &KineticNode, step: [i32; 3]) -> bool {
    let Some(moved_line) = step_line(step) else {
        return false;
    };
    let (a_line, b_line) = (axis_line(a.axis), axis_line(b.axis));
    if a_line == b_line {
        return moved_line == a_line && !(a.kind == KineticKind::Cog && b.kind == KineticKind::Cog);
    }
    match (a.kind, b.kind) {
        (KineticKind::Cog, KineticKind::Cog) => moved_line != a_line && moved_line != b_line,
        (KineticKind::Shaft, KineticKind::Cog) => moved_line != b_line,
        (KineticKind::Cog, KineticKind::Shaft) => moved_line != a_line,
        (KineticKind::Shaft, KineticKind::Shaft) => false,
    }
}

/// The speed `to` turns at when `from` (turning at `from_speed`, in
/// `from`'s local sign) drives it across their shared step: unchanged
/// along a shared axis, negated across a cog mesh, scaled there by the
/// ratio of the cogs' factors so driving a mesh in one direction and
/// back out returns the starting speed. Either way the speed is
/// re-expressed in `to`'s sign, so opposite-facing representations of
/// one rotation agree.
fn transmitted(from: &KineticNode, from_speed: f32, to: &KineticNode) -> f32 {
    let mut speed = from_speed * axis_sign(from.axis) * axis_sign(to.axis);
    if axis_line(from.axis) != axis_line(to.axis) {
        speed = -speed * (to.effective_factor() / from.effective_factor());
    }
    speed
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Whether two assigned speeds at one block disagree (beyond float noise).
fn disagrees(a: f32, b: f32) -> bool {
    (a - b).abs() > 1e-4 * (1.0 + a.abs().max(b.abs()))
}

/// The resolved state of one connected network, as read at one block.
// no wire: the answer a resolution computes inside the mod; only the fields a renderer or machine reads locally.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct KineticInfo {
    /// Signed revolutions per minute at the block read: the network's
    /// speed there, or 0 when the network has no source, is over-stressed
    /// or conflicted.
    pub signed_speed_rpm: f32,
    /// Total stress capacity generated in the network.
    pub stress_capacity: f32,
    /// Total stress impact consumed in the network.
    pub stress_impact: f32,
    /// Whether the impact exceeds the capacity: the network stalls.
    pub over_stressed: bool,
    /// Whether sources disagree about some block's speed, or a
    /// transmission cannot be represented: the network stalls.
    pub conflicted: bool,
    /// Whether any node in the network generates rotation.
    pub powered: bool,
    /// Blocks in the connected network.
    pub node_count: usize,
}

impl KineticInfo {
    /// The angle, in degrees in `[0, 360)`, of a part at `angle_degrees`
    /// after turning at this network's speed for `partial_ticks` of a
    /// tick: an animated shaft or cog in a block entity renderer.
    pub fn advanced_angle(&self, angle_degrees: f32, partial_ticks: f32) -> f32 {
        advance_angle(angle_degrees, self.signed_speed_rpm, partial_ticks)
    }
}

/// The angle, in degrees in `[0, 360)`, of a part at `angle_degrees` after
/// turning at `signed_speed_rpm` for `partial_ticks` of a tick (20 ticks
/// per second, so one tick at `rpm` turns `rpm * 0.3` degrees; reverse
/// speeds turn backwards and wrap). A block entity renderer accumulating
/// a rotating part's angle calls this per frame with the speed
/// [`kinetic_speed_at`] resolved for its block.
pub fn advance_angle(angle_degrees: f32, signed_speed_rpm: f32, partial_ticks: f32) -> f32 {
    // rem_euclid may round a tiny negative remainder up to exactly 360.0;
    // the documented range is [0, 360).
    let wrapped = (angle_degrees + signed_speed_rpm * 0.3 * partial_ticks).rem_euclid(360.0);
    if wrapped == 360.0 { 0.0 } else { wrapped }
}

/// One level's kinetic nodes and the networks they form. A mod keeps one
/// of these in its block-entity Part state (or builds one with
/// [`kinetic_graph_at`] and caches it), inserting and removing nodes as
/// blocks are placed and broken, and resolves speeds with
/// [`resolve_at`](KineticGraph::resolve_at). Resolution recomputes the
/// connected component at the block read, so the graph itself holds no
/// stale speed: breaking a shaft splits the network on the next read,
/// and placing one reconnects it.
// no wire: a mod-side graph held in Part state; it is resolved where it is held, never sent.
// exhaustive: its nodes are private; mods build it with KineticGraph::new and its insert methods
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KineticGraph {
    nodes: BTreeMap<[i32; 3], KineticNode>,
}

impl KineticGraph {
    /// An empty graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// The node at `pos`, if the graph holds one.
    pub fn node_at(&self, pos: [i32; 3]) -> Option<KineticNode> {
        self.nodes.get(&pos).copied()
    }

    /// Whether the graph holds a node at `pos`.
    pub fn contains(&self, pos: [i32; 3]) -> bool {
        self.nodes.contains_key(&pos)
    }

    /// How many nodes the graph holds (across every network in it).
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the graph holds no nodes.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Every position the graph holds a node at, in position order.
    pub fn positions(&self) -> Vec<[i32; 3]> {
        self.nodes.keys().copied().collect()
    }

    /// Places `node` at `pos` — placing updates an existing node in place —
    /// and returns the node replaced there, if any.
    pub fn insert(&mut self, pos: [i32; 3], node: KineticNode) -> Option<KineticNode> {
        self.nodes.insert(pos, node)
    }

    /// Breaks the node at `pos`, returning it if there was one. Networks
    /// the node joined read as split from the next resolution on.
    pub fn remove(&mut self, pos: [i32; 3]) -> Option<KineticNode> {
        self.nodes.remove(&pos)
    }

    /// Drops every node.
    pub fn clear(&mut self) {
        self.nodes.clear();
    }

    /// The positions of the nodes transmitting with the node at `pos`
    /// (its shaft continuations and cog meshes), in direction order.
    /// Empty when there is no node at `pos`.
    pub fn neighbours(&self, pos: [i32; 3]) -> Vec<[i32; 3]> {
        let Some(node) = self.nodes.get(&pos) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for direction in Direction::ALL {
            let step = direction.normal();
            let Some(other) = self.nodes.get(&add(pos, step)) else {
                continue;
            };
            if connects(node, other, step) {
                out.push(add(pos, step));
            }
        }
        out
    }

    /// Resolves the network connected to `pos`: `None` when the graph
    /// holds no node there, else the network's totals with the signed
    /// speed at `pos` (see [`KineticInfo`]).
    pub fn resolve_at(&self, pos: [i32; 3]) -> Option<KineticInfo> {
        self.nodes.get(&pos)?;
        // The connected component at pos.
        let mut component: BTreeSet<[i32; 3]> = BTreeSet::from([pos]);
        let mut queue = VecDeque::from([pos]);
        while let Some(at) = queue.pop_front() {
            for next in self.neighbours(at) {
                if component.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        let mut stress_capacity = 0.0f32;
        let mut stress_impact = 0.0f32;
        for at in &component {
            let node = &self.nodes[at];
            stress_capacity += finite_or_zero(node.stress_capacity).max(0.0);
            stress_impact += finite_or_zero(node.stress_impact).max(0.0);
        }
        // Every source drives the component; a block reached with two
        // different speeds conflicts the whole network.
        let mut assigned: BTreeMap<[i32; 3], f32> = BTreeMap::new();
        let mut queue = VecDeque::new();
        let mut powered = false;
        for at in &component {
            let node = &self.nodes[at];
            if node.is_source() {
                powered = true;
                assigned.insert(*at, finite_or_zero(node.generated_speed_rpm));
                queue.push_back(*at);
            }
        }
        let mut conflicted = false;
        while let Some(at) = queue.pop_front() {
            let from = &self.nodes[&at];
            let from_speed = assigned[&at];
            for next in self.neighbours(at) {
                let candidate = transmitted(from, from_speed, &self.nodes[&next]);
                if !candidate.is_finite() {
                    // An unrepresentable speed (a factor ratio that overflows)
                    // stalls the network rather than propagating infinity.
                    conflicted = true;
                    continue;
                }
                match assigned.get(&next) {
                    None => {
                        assigned.insert(next, candidate);
                        queue.push_back(next);
                    }
                    Some(&held) if disagrees(held, candidate) => conflicted = true,
                    _ => {}
                }
            }
        }
        let over_stressed = stress_impact > stress_capacity;
        let signed_speed_rpm = if powered && !conflicted && !over_stressed {
            assigned.get(&pos).copied().unwrap_or(0.0)
        } else {
            0.0
        };
        Some(KineticInfo {
            signed_speed_rpm,
            stress_capacity,
            stress_impact,
            over_stressed,
            conflicted,
            powered,
            node_count: component.len(),
        })
    }

    /// The signed speed at `pos` in revolutions per minute: 0 when there
    /// is no node there or its network is unpowered, over-stressed or
    /// conflicted.
    pub fn speed_at(&self, pos: [i32; 3]) -> f32 {
        self.resolve_at(pos)
            .map_or(0.0, |info| info.signed_speed_rpm)
    }
}

fn add(pos: [i32; 3], step: [i32; 3]) -> [i32; 3] {
    [
        pos[0].saturating_add(step[0]),
        pos[1].saturating_add(step[1]),
        pos[2].saturating_add(step[2]),
    ]
}

/// A block's kinetic part, as NeoForge's block capabilities answer one:
/// the [`KineticNode`] to register for the block (its axis, shaft or cog,
/// generation and consumption), or `None` when the block takes no part in
/// a kinetic network. A mod answers [`KINETIC`] for its shaft, cog and
/// machine block entities from its Part providers (`block_capability` on
/// the block registrar, `block_entity_capability_before_game` on the
/// block entity registrar); other mods — a rotation block in a
/// Create Crafts & Additions port, a speed reader in an addon — then
/// reach it through [`LevelRef::capability`] or [`kinetic_info_at`]
/// without knowing which mod placed the block. The handler is stateless:
/// it reads the spec from the block entity it was built for, given `host`.
pub trait KineticHandler: Send + Sync {
    /// The node this block contributes to its network, or `None` for a
    /// block outside every network.
    fn kinetic(&self, host: &mut dyn ServerHost) -> Option<KineticNode>;
}

/// Rotation, as NeoForge 26.3's block capabilities answer one side of a
/// block: [`KINETIC`]'s name is `horizon:kinetic`. The game itself answers
/// no default — every network block is a mod's, registered by its mod —
/// so a position with no answering provider is simply not in a network.
/// Reach it with [`LevelRef::capability`] and the [`KINETIC`] key, or let
/// [`kinetic_info_at`] walk a whole network for you.
pub const KINETIC: CapabilityKey<dyn KineticHandler> = CapabilityKey::new("horizon:kinetic");

/// A [`KineticHandler`] answering one fixed [`KineticNode`]: the handler a
/// mod's simple shaft, cog or machine registers when the block's spec
/// never changes (the axis is in its block state, read by the provider
/// that builds this handler).
// no wire: a mod-side handler invoked where it was built; never crosses the boundary.
// exhaustive: its node is private; mods build it with FixedKineticHandler::new
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FixedKineticHandler {
    node: KineticNode,
}

impl FixedKineticHandler {
    /// A handler answering `node` at every block it is registered for.
    pub const fn new(node: KineticNode) -> Self {
        Self { node }
    }

    /// The node this handler answers.
    pub const fn node(&self) -> KineticNode {
        self.node
    }
}

impl KineticHandler for FixedKineticHandler {
    fn kinetic(&self, _: &mut dyn ServerHost) -> Option<KineticNode> {
        Some(self.node)
    }
}

/// Builds the kinetic network connected to `pos` in `level` by walking
/// the [`KINETIC`] capability over its neighbours (shaft by shaft, cog by
/// cog): `None` when no provider answers a node at `pos`. The graph is
/// built fresh per call; keep and refresh it in Part state for a network
/// read every tick (see the module documentation).
pub fn kinetic_graph_at(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
) -> Option<KineticGraph> {
    let mut graph = KineticGraph::new();
    let mut seen: BTreeSet<[i32; 3]> = BTreeSet::from([pos]);
    let mut queue = VecDeque::from([pos]);
    while let Some(at) = queue.pop_front() {
        let node = level
            .capability(host, &KINETIC, at, None)
            .and_then(|handler| handler.kinetic(host));
        let Some(node) = node else {
            if at == pos {
                return None;
            }
            continue;
        };
        graph.insert(at, node);
        for direction in Direction::ALL {
            let next = add(at, direction.normal());
            if seen.insert(next) {
                queue.push_back(next);
            }
        }
    }
    Some(graph)
}

/// The network connected to `pos` in `level`, resolved (see
/// [`KineticGraph::resolve_at`]): `None` when no provider answers a
/// kinetic node there. One capability walk per call — for a block read
/// every tick, cache a [`KineticGraph`] instead.
pub fn kinetic_info_at(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
) -> Option<KineticInfo> {
    kinetic_graph_at(host, level, pos)?.resolve_at(pos)
}

/// The signed speed at `pos` in `level`, in revolutions per minute: 0
/// when no provider answers a kinetic node there or its network is
/// unpowered, over-stressed or conflicted.
pub fn kinetic_speed_at(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> f32 {
    kinetic_info_at(host, level, pos).map_or(0.0, |info| info.signed_speed_rpm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shaft_line() -> KineticGraph {
        // A generating shaft driving two plain shafts along +X.
        let mut graph = KineticGraph::new();
        graph.insert(
            [0, 0, 0],
            KineticNode::shaft(Direction::East).generating(64.0, 100.0),
        );
        graph.insert([1, 0, 0], KineticNode::shaft(Direction::East));
        graph.insert([2, 0, 0], KineticNode::shaft(Direction::East));
        graph
    }

    #[test]
    fn a_shaft_line_carries_the_source_speed_straight() {
        let graph = shaft_line();
        let info = graph.resolve_at([2, 0, 0]).expect("the far shaft resolves");
        assert_eq!(info.signed_speed_rpm, 64.0);
        assert_eq!(info.node_count, 3);
        assert!(info.powered);
        assert!(!info.over_stressed);
        assert!(!info.conflicted);
        assert_eq!(graph.speed_at([9, 9, 9]), 0.0);
        assert!(graph.resolve_at([9, 9, 9]).is_none());
    }

    #[test]
    fn a_cog_mesh_reverses_and_scales_the_speed() {
        // Source shaft along X meshes a cog on Z at its end; the cog's
        // axle carries the (reversed, doubled) speed to a shaft on Z.
        let mut graph = KineticGraph::new();
        graph.insert(
            [0, 0, 0],
            KineticNode::shaft(Direction::East).generating(64.0, 100.0),
        );
        graph.insert(
            [1, 0, 0],
            KineticNode::cog(Direction::South).with_speed_factor(2.0),
        );
        graph.insert(
            [1, 0, 1],
            KineticNode::shaft(Direction::South).consuming(5.0),
        );
        assert_eq!(graph.speed_at([1, 0, 0]), -128.0);
        let info = graph
            .resolve_at([1, 0, 1])
            .expect("the axle shaft resolves");
        assert_eq!(info.signed_speed_rpm, -128.0);
        assert_eq!(info.stress_impact, 5.0);
        assert_eq!(info.stress_capacity, 100.0);
        assert!(!info.conflicted);
    }

    #[test]
    fn two_meshing_cogs_reverse_and_only_along_the_third_axis() {
        // Cogs on Z and X mesh along Y: the second cog turns reversed.
        let mut graph = KineticGraph::new();
        graph.insert(
            [0, 0, 0],
            KineticNode::cog(Direction::South).generating(32.0, 10.0),
        );
        graph.insert([0, 1, 0], KineticNode::cog(Direction::East));
        assert_eq!(graph.speed_at([0, 1, 0]), -32.0);
        // The same pair along the first cog's axle does not mesh.
        let mut facing = KineticGraph::new();
        facing.insert([0, 0, 0], KineticNode::cog(Direction::South));
        facing.insert([0, 0, 1], KineticNode::cog(Direction::East));
        assert_eq!(
            facing.resolve_at([0, 0, 0]).expect("resolves").node_count,
            1
        );
    }

    #[test]
    fn breaking_a_block_splits_the_network_and_replacing_it_reconnects() {
        let mut graph = shaft_line();
        assert_eq!(graph.speed_at([2, 0, 0]), 64.0);
        let broken = graph.remove([1, 0, 0]).expect("the middle shaft breaks");
        assert_eq!(broken.axis, Direction::East);
        let info = graph
            .resolve_at([2, 0, 0])
            .expect("the far side still resolves");
        assert_eq!(info.signed_speed_rpm, 0.0);
        assert!(!info.powered);
        assert_eq!(info.node_count, 1);
        graph.insert([1, 0, 0], KineticNode::shaft(Direction::East));
        assert_eq!(graph.speed_at([2, 0, 0]), 64.0);
    }

    #[test]
    fn an_over_stressed_network_stalls_at_zero() {
        let mut graph = shaft_line();
        graph.insert(
            [2, 0, 0],
            KineticNode::shaft(Direction::East).consuming(200.0),
        );
        let info = graph.resolve_at([0, 0, 0]).expect("the source resolves");
        assert_eq!(info.signed_speed_rpm, 0.0);
        assert!(info.over_stressed);
        assert!(info.powered);
        assert_eq!(info.stress_impact, 200.0);
    }

    #[test]
    fn disagreeing_sources_conflict_the_network() {
        let mut graph = KineticGraph::new();
        graph.insert(
            [0, 0, 0],
            KineticNode::shaft(Direction::East).generating(64.0, 100.0),
        );
        graph.insert([1, 0, 0], KineticNode::shaft(Direction::East));
        graph.insert(
            [2, 0, 0],
            KineticNode::shaft(Direction::East).generating(-64.0, 100.0),
        );
        let info = graph.resolve_at([1, 0, 0]).expect("the middle resolves");
        assert_eq!(info.signed_speed_rpm, 0.0);
        assert!(info.conflicted);
        assert_eq!(info.node_count, 3);
    }

    #[test]
    fn an_angle_advances_at_rpm_and_wraps_both_ways() {
        // 100 rpm is 30 degrees per tick.
        assert!((advance_angle(350.0, 100.0, 1.0) - 20.0).abs() < 1e-4);
        assert!((advance_angle(10.0, -100.0, 1.0) - 340.0).abs() < 1e-4);
        assert!((advance_angle(45.0, 100.0, 0.5) - 60.0).abs() < 1e-4);
        // A tiny negative step rounds to 360.0 in rem_euclid; it stays in [0, 360).
        assert_eq!(advance_angle(0.0, -0.001, 0.001), 0.0);
    }

    #[test]
    fn a_mesh_re_expresses_the_speed_in_each_blocks_sign() {
        // An East shaft at +64 and a West shaft at -64 are the same
        // rotation; both drive a South cog at the same speed.
        let drive = |axis: Direction, speed: f32| {
            let mut graph = KineticGraph::new();
            graph.insert([0, 0, 0], KineticNode::shaft(axis).generating(speed, 100.0));
            graph.insert([1, 0, 0], KineticNode::cog(Direction::South));
            graph.speed_at([1, 0, 0])
        };
        assert_eq!(drive(Direction::East, 64.0), -64.0);
        assert_eq!(drive(Direction::West, -64.0), -64.0);
    }

    #[test]
    fn an_unrepresentable_mesh_speed_stalls_instead_of_going_infinite() {
        let mut graph = KineticGraph::new();
        graph.insert(
            [0, 0, 0],
            KineticNode::shaft(Direction::East).generating(64.0, 100.0),
        );
        graph.insert(
            [1, 0, 0],
            KineticNode::cog(Direction::South).with_speed_factor(1e38),
        );
        let info = graph.resolve_at([1, 0, 0]).expect("the cog resolves");
        assert!(info.conflicted);
        assert_eq!(info.signed_speed_rpm, 0.0);
    }

    #[test]
    fn a_fixed_handler_answers_its_node() {
        let node = KineticNode::cog(Direction::Up).consuming(3.0);
        let handler = FixedKineticHandler::new(node);
        let mut host = crate::testing::FakeHost::new();
        assert_eq!(handler.kinetic(&mut host), Some(node));
        assert_eq!(handler.node(), node);
        assert!(!node.is_source());
    }

    #[test]
    fn a_bad_cog_factor_reads_as_one() {
        assert_eq!(KineticNode::cog(Direction::Up).effective_factor(), 1.0);
        assert_eq!(
            KineticNode::cog(Direction::Up)
                .with_speed_factor(f32::NAN)
                .effective_factor(),
            1.0
        );
        assert_eq!(
            KineticNode::cog(Direction::Up)
                .with_speed_factor(0.5)
                .effective_factor(),
            0.5
        );
        assert_eq!(
            KineticNode::shaft(Direction::Up)
                .with_speed_factor(4.0)
                .effective_factor(),
            1.0
        );
    }
}
