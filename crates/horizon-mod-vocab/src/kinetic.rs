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
//! A mod that already knows two nodes rotate together, a belt between
//! distant pulleys or a chain drive across a room, states that with
//! [`KineticGraph::link`]: an explicit signed, nonzero, finite ratio.
//! The solver treats the link like any other edge for speed, stress and
//! conflicts. A pulley or other block that knows its partner answers
//! [`KineticHandler::kinetic_links`]; [`kinetic_graph_at`] follows those
//! statements, so any reader of [`KINETIC`] joins a network that
//! adjacency alone would leave split.
//!
//! Out of scope here, by design: gearboxes, clutches and other Create
//! transmission blocks that are not a stated graph link (a mod models
//! one as a node whose handler answers a speed factor or no node at all
//! while disengaged); belt rendering and item transport; contraptions,
//! which need moving multi-block entities beyond this graph; and
//! carrying speeds to the client — the capability and the resolver are
//! server-side like the other block capabilities, so a client renderer
//! reads a speed its mod synced into the block entity itself.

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

/// A belt or chain statement from one kinetic node: the partner block and
/// the signed ratio that turns this node's speed into the partner's
/// (`partner speed = this node's speed * ratio`). The world walk follows
/// these statements so a reader of [`KINETIC`] can join a network that
/// adjacency alone would leave split.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct KineticLink {
    /// The partner block's position.
    pub partner: [i32; 3],
    /// Partner speed is this node's speed times `ratio`. Must be nonzero
    /// and finite; the walk skips a statement that is not.
    pub ratio: f32,
}

impl KineticLink {
    /// A statement that the node at this block is belted or chained to
    /// `partner` at `ratio`.
    pub const fn new(partner: [i32; 3], ratio: f32) -> Self {
        Self { partner, ratio }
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

/// Why [`KineticGraph::link`] refused a belt or chain link. The graph is
/// unchanged on every refusal.
// no wire: a mod-side refusal from KineticGraph::link; the graph never crosses the boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KineticLinkError {
    /// `ratio` was zero, NaN or infinite.
    InvalidRatio,
    /// `from` and `to` named the same position.
    SelfLink,
    /// One or both endpoints had no node in the graph.
    MissingEndpoint,
    /// The same pair already had a link, in either order.
    Duplicate,
}

/// How a stated link carries speed from one endpoint to the other.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LinkStep {
    /// Both endpoints declared the link but disagree on its transmission.
    Conflict,
    /// Partner speed is this node's speed times `ratio`.
    Multiply(f32),
    /// Partner speed is this node's speed divided by `ratio`.
    Divide(f32),
}

impl LinkStep {
    /// The partner's speed, or `None` when a turning node would leave it
    /// infinite or too slow for a normal float.
    fn apply(self, from_speed: f32) -> Option<f32> {
        let speed = match self {
            Self::Conflict => return None,
            Self::Multiply(ratio) => from_speed * ratio,
            Self::Divide(ratio) => from_speed / ratio,
        };
        (speed.is_normal() || from_speed == 0.0).then_some(speed)
    }
}

/// [`disagrees`] for a network holding a stated link, whose ratio can make
/// both speeds tiny: the tolerance is relative only, so opposite tiny
/// speeds still conflict, including where a shaft edge closes the cycle.
/// Adjacency-only networks keep the absolute floor in [`disagrees`].
fn link_disagrees(a: f32, b: f32) -> bool {
    (a - b).abs() > 1e-4 * a.abs().max(b.abs())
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
// exhaustive: its nodes and links are private; mods build it with KineticGraph::new and its insert and link methods
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KineticGraph {
    nodes: BTreeMap<[i32; 3], KineticNode>,
    /// Belt and chain links: for each endpoint, the partner and how this
    /// node's speed becomes the partner's.
    links: BTreeMap<[i32; 3], BTreeMap<[i32; 3], LinkStep>>,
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
    /// the node joined read as split from the next resolution on. Links
    /// that named the node are dropped with it.
    pub fn remove(&mut self, pos: [i32; 3]) -> Option<KineticNode> {
        if let Some(partners) = self.links.remove(&pos) {
            for partner in partners.into_keys() {
                self.unlink_from(partner, pos);
            }
        }

        self.nodes.remove(&pos)
    }

    /// Drops every node and every link.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.links.clear();
    }

    /// Links the existing nodes at `from` and `to` with a signed speed
    /// `ratio`: the node at `to` turns at the `from` node's speed times
    /// `ratio`. A belt or chain drive between distant blocks is stated
    /// this way; the solver treats the link like an adjacency edge for
    /// speed, stress and conflicts. `ratio` must be nonzero and finite;
    /// one that takes a speed out of a float's normal range stalls the
    /// network as conflicted, as an overflowing cog mesh does.
    /// A missing endpoint, a self-link, or a second link between the
    /// same pair (in either order) is refused and the graph is unchanged.
    pub fn link(
        &mut self,
        from: [i32; 3],
        to: [i32; 3],
        ratio: f32,
    ) -> Result<(), KineticLinkError> {
        if !ratio.is_finite() || ratio == 0.0 {
            return Err(KineticLinkError::InvalidRatio);
        }
        if from == to {
            return Err(KineticLinkError::SelfLink);
        }
        if !self.nodes.contains_key(&from) || !self.nodes.contains_key(&to) {
            return Err(KineticLinkError::MissingEndpoint);
        }
        if self
            .links
            .get(&from)
            .is_some_and(|partners| partners.contains_key(&to))
        {
            return Err(KineticLinkError::Duplicate);
        }
        self.links
            .entry(from)
            .or_default()
            .insert(to, LinkStep::Multiply(ratio));
        self.links
            .entry(to)
            .or_default()
            .insert(from, LinkStep::Divide(ratio));
        Ok(())
    }

    /// Drops the link between `a` and `b`, given in either order: the belt
    /// or chain came off while both blocks stay. Returns whether the pair
    /// had a link; adjacency is unaffected.
    pub fn unlink(&mut self, a: [i32; 3], b: [i32; 3]) -> bool {
        let linked = self.unlink_from(a, b);
        self.unlink_from(b, a);
        linked
    }

    /// Drops `from`'s half of its link to `to`.
    fn unlink_from(&mut self, from: [i32; 3], to: [i32; 3]) -> bool {
        let Some(partners) = self.links.get_mut(&from) else {
            return false;
        };
        let linked = partners.remove(&to).is_some();
        if partners.is_empty() {
            self.links.remove(&from);
        }
        linked
    }

    /// Adjacency neighbours and stated link partners of the node at `pos`.
    fn transmission_edges(&self, pos: [i32; 3]) -> Vec<([i32; 3], Option<LinkStep>)> {
        let mut out: Vec<([i32; 3], Option<LinkStep>)> = self
            .neighbours(pos)
            .into_iter()
            .map(|next| (next, None))
            .collect();
        if let Some(partners) = self.links.get(&pos) {
            for (partner, step) in partners {
                out.push((*partner, Some(*step)));
            }
        }
        out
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
        let mut conflicted = false;
        while let Some(at) = queue.pop_front() {
            for (next, step) in self.transmission_edges(at) {
                conflicted |= matches!(step, Some(LinkStep::Conflict));
                if component.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        // A stated link can scale speeds below the adjacency tolerance
        // floor, so every edge of a linked network compares relatively.
        let linked = component.iter().any(|at| {
            self.links
                .get(at)
                .is_some_and(|partners| partners.keys().any(|next| component.contains(next)))
        });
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
        while let Some(at) = queue.pop_front() {
            let from = &self.nodes[&at];
            let from_speed = assigned[&at];
            for (next, link) in self.transmission_edges(at) {
                let candidate = match link {
                    Some(step) => step.apply(from_speed),
                    None => Some(transmitted(from, from_speed, &self.nodes[&next]))
                        .filter(|speed| speed.is_finite()),
                };
                let Some(candidate) = candidate else {
                    // An unrepresentable speed (a factor ratio that overflows)
                    // stalls the network rather than propagating infinity.
                    conflicted = true;
                    continue;
                };
                let disagrees = if linked { link_disagrees } else { disagrees };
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

    /// Belt or chain partners of the node [`kinetic`](KineticHandler::kinetic)
    /// answers, each with the signed ratio that turns this node's speed
    /// into the partner's. The default is no links, so existing handlers
    /// compile unchanged. Both ends must declare the link. A one-sided
    /// declaration is ignored and inconsistent ratios stall the component.
    /// The walk considers the first 64 entries per node and returns None
    /// if more than 16,384 mutually declared statements would be processed in one walk.
    fn kinetic_links(&self, host: &mut dyn ServerHost) -> Vec<KineticLink> {
        let _ = host;
        Vec::new()
    }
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
/// cog) and over each node's [`KineticLink`] partners: `None` when no
/// provider answers a node at `pos` or the walk exceeds 16,384 mutually declared link
/// statements. Both endpoints must declare a link for it to transmit.
/// The graph is built fresh per call;
/// keep and refresh it in Part state for a network read every tick (see
/// the module documentation).
pub fn kinetic_graph_at(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
) -> Option<KineticGraph> {
    let mut graph = KineticGraph::new();
    let mut seen: BTreeSet<[i32; 3]> = BTreeSet::from([pos]);
    let mut queue = VecDeque::from([pos]);
    let mut statements: Vec<([i32; 3], [i32; 3], f32)> = Vec::new();
    // A proposed partner can be probed without becoming reachable. Reuse
    // the same bounded answer when a confirmed link brings it into the walk.
    let mut probes = BTreeMap::new();
    let mut probe = |at| {
        let handler = level.capability(host, &KINETIC, at, None)?;
        let node = handler.kinetic(host)?;
        let links: Vec<_> = handler
            .kinetic_links(host)
            .into_iter()
            .take(64)
            .filter(|link| link.partner != at && link.ratio.is_finite() && link.ratio != 0.0)
            .collect();
        Some((node, links))
    };
    while let Some(at) = queue.pop_front() {
        let Some((node, links)) = probes.remove(&at).unwrap_or_else(|| probe(at)) else {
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
        // A node with no links cannot confirm a later proposal. Remember
        // only nonempty answers for expanded nodes.
        if !links.is_empty() {
            probes.insert(at, Some((node, links.clone())));
        }
        for link in links {
            if graph.contains(link.partner) && !probes.contains_key(&link.partner) {
                continue;
            }
            let partner = probes
                .entry(link.partner)
                .or_insert_with(|| probe(link.partner));
            if !partner
                .as_ref()
                .is_some_and(|(_, back)| back.iter().any(|other| other.partner == at))
            {
                continue;
            }
            if statements.len() == 16_384 {
                return None;
            }
            statements.push((at, link.partner, link.ratio));
            if seen.insert(link.partner) {
                queue.push_back(link.partner);
            }
        }
    }
    apply_discovered_links(&mut graph, &statements);
    Some(graph)
}

/// Whether `from_to` and `to_from` are reciprocals within the linked
/// solver's relative tolerance.
fn ratios_reciprocal(from_to: f32, to_from: f32) -> bool {
    let product = from_to * to_from;
    product.is_finite() && !link_disagrees(product, 1.0)
}

/// Applies walk-recorded belt statements with [`KineticGraph::link`].
/// A pair stated from both ends applies once; non-reciprocal ratios mark
/// the built graph conflicted. Invalid statements and missing partners
/// are skipped.
fn apply_discovered_links(graph: &mut KineticGraph, statements: &[([i32; 3], [i32; 3], f32)]) {
    let mut pairs = BTreeMap::new();
    for &(from, to, ratio) in statements {
        let key = (from.min(to), from.max(to));
        let directions = pairs.entry(key).or_insert_with(|| [Vec::new(), Vec::new()]);
        directions[usize::from(from > to)].push(ratio);
    }
    for ((a, b), [forward, reverse]) in pairs {
        let (Some(&ratio), Some(_)) = (forward.first(), reverse.first()) else {
            continue;
        };
        if graph.link(a, b, ratio).is_err() {
            continue;
        }
        // Both directions together have at most 128 entries per pair.
        if forward
            .iter()
            .any(|&f| reverse.iter().any(|&r| !ratios_reciprocal(f, r)))
        {
            graph
                .links
                .entry(a)
                .or_default()
                .insert(b, LinkStep::Conflict);
            graph
                .links
                .entry(b)
                .or_default()
                .insert(a, LinkStep::Conflict);
        }
    }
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
#[path = "kinetic/tests.rs"]
mod tests;
