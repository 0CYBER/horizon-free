use super::*;

fn motor() -> KineticNode {
    KineticNode::shaft(Direction::East).generating(64.0, 100.0)
}

fn shaft() -> KineticNode {
    KineticNode::shaft(Direction::East)
}

fn mill() -> KineticNode {
    KineticNode::shaft(Direction::East).consuming(20.0)
}

fn shaft_line() -> KineticGraph {
    // A generating shaft driving two plain shafts along +X.
    let mut graph = KineticGraph::new();
    graph.insert([0, 0, 0], motor());
    graph.insert([1, 0, 0], shaft());
    graph.insert([2, 0, 0], shaft());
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
    graph.insert([0, 0, 0], motor());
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
    graph.insert([1, 0, 0], shaft());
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
    graph.insert([0, 0, 0], motor());
    graph.insert([1, 0, 0], shaft());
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
    graph.insert([0, 0, 0], motor());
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
    assert!(handler.kinetic_links(&mut host).is_empty());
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

fn distant_pulleys() -> KineticGraph {
    let mut graph = KineticGraph::new();
    graph.insert([0, 0, 0], motor().consuming(10.0));
    graph.insert([6, 0, 0], mill());
    graph
}

#[test]
fn linked_distant_pulleys_share_speed_and_sum_stress() {
    let mut graph = distant_pulleys();
    graph
        .link([0, 0, 0], [6, 0, 0], 1.0)
        .expect("ratio 1 links the pulleys");
    let near = graph.resolve_at([0, 0, 0]).expect("the source pulley");
    let far = graph.resolve_at([6, 0, 0]).expect("the far pulley");
    assert_eq!(near.signed_speed_rpm, 64.0);
    assert_eq!(far.signed_speed_rpm, 64.0);
    assert_eq!(near.stress_capacity, 100.0);
    assert_eq!(far.stress_capacity, 100.0);
    assert_eq!(near.stress_impact, 30.0);
    assert_eq!(far.stress_impact, 30.0);
    assert_eq!(near.node_count, 2);
    assert_eq!(far.node_count, 2);
    assert!(!near.over_stressed);
    assert!(!near.conflicted);
}

#[test]
fn a_crossed_belt_reverses_the_far_pulley() {
    let mut graph = distant_pulleys();
    graph
        .link([0, 0, 0], [6, 0, 0], -1.0)
        .expect("ratio -1 links the pulleys");
    assert_eq!(graph.speed_at([0, 0, 0]), 64.0);
    assert_eq!(graph.speed_at([6, 0, 0]), -64.0);
}

#[test]
fn a_diagonal_link_crosses_an_occupied_gap() {
    let mut graph = KineticGraph::new();
    graph.insert(
        [0, 0, 0],
        KineticNode::shaft(Direction::East).generating(32.0, 50.0),
    );
    // Occupies the gap a phantom shaft line would need, and does not
    // transmit to either pulley.
    graph.insert([1, 0, 0], KineticNode::shaft(Direction::Up));
    graph.insert([2, 1, 0], shaft());
    graph
        .link([0, 0, 0], [2, 1, 0], 1.0)
        .expect("the diagonal link succeeds");
    assert_eq!(graph.speed_at([2, 1, 0]), 32.0);
    let gap = graph.resolve_at([1, 0, 0]).expect("the gap block");
    assert_eq!(gap.node_count, 1);
    assert!(!gap.powered);
    assert_eq!(
        graph.resolve_at([0, 0, 0]).expect("the source").node_count,
        2
    );
}

#[test]
fn zero_nan_and_infinite_ratios_are_refused_unchanged() {
    let mut graph = distant_pulleys();
    let before = graph.clone();
    for ratio in [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            graph.link([0, 0, 0], [6, 0, 0], ratio),
            Err(KineticLinkError::InvalidRatio)
        );
        assert_eq!(graph, before);
    }
    assert_eq!(graph.resolve_at([0, 0, 0]).expect("source").node_count, 1);
    assert_eq!(graph.resolve_at([6, 0, 0]).expect("far").node_count, 1);
}

#[test]
fn a_missing_endpoint_is_refused_unchanged() {
    let mut graph = distant_pulleys();
    let before = graph.clone();
    assert_eq!(
        graph.link([0, 0, 0], [9, 9, 9], 1.0),
        Err(KineticLinkError::MissingEndpoint)
    );
    assert_eq!(
        graph.link([9, 9, 9], [6, 0, 0], 1.0),
        Err(KineticLinkError::MissingEndpoint)
    );
    assert_eq!(graph, before);
}

#[test]
fn a_duplicate_pair_is_refused_and_the_first_link_stands() {
    let mut graph = distant_pulleys();
    graph
        .link([0, 0, 0], [6, 0, 0], 1.0)
        .expect("the first link");
    let before = graph.clone();
    assert_eq!(
        graph.link([0, 0, 0], [6, 0, 0], -1.0),
        Err(KineticLinkError::Duplicate)
    );
    assert_eq!(
        graph.link([6, 0, 0], [0, 0, 0], -1.0),
        Err(KineticLinkError::Duplicate)
    );
    assert_eq!(graph, before);
    assert_eq!(graph.speed_at([6, 0, 0]), 64.0);
}

#[test]
fn a_self_link_is_refused_unchanged() {
    let mut graph = distant_pulleys();
    let before = graph.clone();
    assert_eq!(
        graph.link([0, 0, 0], [0, 0, 0], 1.0),
        Err(KineticLinkError::SelfLink)
    );
    assert_eq!(graph, before);
}

#[test]
fn removing_a_pulley_drops_its_link() {
    let mut graph = distant_pulleys();
    graph
        .link([0, 0, 0], [6, 0, 0], 1.0)
        .expect("the pulleys link");
    graph.remove([0, 0, 0]).expect("the source pulley breaks");
    assert!(graph.resolve_at([0, 0, 0]).is_none());
    let far = graph.resolve_at([6, 0, 0]).expect("the far pulley remains");
    assert_eq!(far.node_count, 1);
    assert!(!far.powered);
    assert_eq!(far.signed_speed_rpm, 0.0);
    graph.insert([0, 0, 0], motor());
    assert_eq!(
        graph
            .resolve_at([6, 0, 0])
            .expect("still unlinked")
            .node_count,
        1
    );
    graph
        .link([0, 0, 0], [6, 0, 0], 1.0)
        .expect("a new link can be stated after the removal");
    assert_eq!(graph.speed_at([6, 0, 0]), 64.0);
}

#[test]
fn adjacency_only_graphs_resolve_as_before() {
    let graph = shaft_line();
    let info = graph.resolve_at([2, 0, 0]).expect("the far shaft");
    assert_eq!(info.signed_speed_rpm, 64.0);
    assert_eq!(info.node_count, 3);
    assert_eq!(graph.neighbours([1, 0, 0]), vec![[0, 0, 0], [2, 0, 0]]);
    let mut distant = distant_pulleys();
    assert_eq!(
        distant
            .resolve_at([0, 0, 0])
            .expect("unlinked source")
            .node_count,
        1
    );
    assert_eq!(
        distant
            .resolve_at([6, 0, 0])
            .expect("unlinked far")
            .node_count,
        1
    );
    assert_eq!(distant.speed_at([6, 0, 0]), 0.0);
    distant
        .link([0, 0, 0], [6, 0, 0], 1.0)
        .expect("linking does not change adjacency neighbours");
    assert!(distant.neighbours([0, 0, 0]).is_empty());
    assert!(distant.neighbours([6, 0, 0]).is_empty());
}

#[test]
fn an_inconsistent_link_cycle_conflicts_the_network() {
    let mut graph = KineticGraph::new();
    graph.insert([0, 0, 0], motor());
    graph.insert([1, 0, 0], shaft());
    graph.insert([6, 0, 0], shaft());
    graph.insert([7, 0, 0], shaft());
    graph
        .link([1, 0, 0], [6, 0, 0], 1.0)
        .expect("the belt across the gap");
    graph
        .link([7, 0, 0], [0, 0, 0], -1.0)
        .expect("the returning belt");
    let info = graph.resolve_at([1, 0, 0]).expect("the cycle resolves");
    assert_eq!(info.node_count, 4);
    assert!(info.conflicted);
    assert_eq!(info.signed_speed_rpm, 0.0);
}

#[test]
fn unlinking_in_either_order_leaves_both_pulleys_unconnected() {
    let mut graph = distant_pulleys();
    let unlinked = graph.clone();
    assert!(!graph.unlink([0, 0, 0], [6, 0, 0]));
    for (a, b) in [([0, 0, 0], [6, 0, 0]), ([6, 0, 0], [0, 0, 0])] {
        graph.link([0, 0, 0], [6, 0, 0], 1.0).expect("the belt");
        assert_eq!(graph.speed_at([6, 0, 0]), 64.0);
        assert!(graph.unlink(a, b));
        assert_eq!(graph, unlinked);
        assert_eq!(graph.speed_at([6, 0, 0]), 0.0);
    }
}

#[test]
fn a_link_ratio_out_of_float_range_stalls_the_network() {
    for ratio in [f32::MIN_POSITIVE / 128.0, f32::MAX] {
        let mut graph = distant_pulleys();
        graph
            .link([0, 0, 0], [6, 0, 0], ratio)
            .expect("the ratio itself is finite and nonzero");
        for pos in [[0, 0, 0], [6, 0, 0]] {
            let info = graph.resolve_at(pos).expect("a pulley");
            assert!(info.conflicted, "{ratio:e} at {pos:?}");
            assert_eq!(info.signed_speed_rpm, 0.0);
        }
    }
}

#[test]
fn opposite_tiny_link_speeds_still_conflict() {
    let mut graph = distant_pulleys();
    graph.insert([0, 6, 0], shaft());
    let slow = 2.0f32.powi(-24);
    graph.link([0, 0, 0], [6, 0, 0], slow).expect("first belt");
    graph.link([0, 0, 0], [0, 6, 0], slow).expect("second belt");
    assert!(!graph.resolve_at([0, 0, 0]).expect("source").conflicted);
    graph.link([6, 0, 0], [0, 6, 0], -1.0).expect("third belt");
    assert!(graph.resolve_at([0, 0, 0]).expect("source").conflicted);
}

#[test]
fn opposite_tiny_speeds_conflict_across_a_shaft_in_a_linked_network() {
    // Two belts assign opposite tiny speeds to adjacent shafts; the
    // shaft edge between them closes the cycle and must conflict too,
    // not accept the pair under the adjacency tolerance floor.
    let mut graph = KineticGraph::new();
    graph.insert([0, 5, 0], motor());
    graph.insert([6, 0, 0], shaft());
    graph.insert([7, 0, 0], shaft());
    let slow = 2.0f32.powi(-24);
    graph.link([0, 5, 0], [6, 0, 0], slow).expect("first belt");
    graph
        .link([0, 5, 0], [7, 0, 0], -slow)
        .expect("second belt");
    let info = graph.resolve_at([6, 0, 0]).expect("a belted shaft");
    assert!(info.conflicted);
    assert_eq!(info.signed_speed_rpm, 0.0);
    // Adjacency alone keeps the old floor: two tiny opposite sources
    // on one shaft line do not conflict.
    let mut plain = KineticGraph::new();
    plain.insert(
        [0, 0, 0],
        KineticNode::shaft(Direction::East).generating(64.0 * slow, 100.0),
    );
    plain.insert(
        [1, 0, 0],
        KineticNode::shaft(Direction::East).generating(-64.0 * slow, 100.0),
    );
    assert!(!plain.resolve_at([0, 0, 0]).expect("source").conflicted);
}

struct LinkedKinetic {
    node: KineticNode,
    links: Vec<KineticLink>,
}

impl KineticHandler for LinkedKinetic {
    fn kinetic(&self, _: &mut dyn ServerHost) -> Option<KineticNode> {
        Some(self.node)
    }
    fn kinetic_links(&self, _: &mut dyn ServerHost) -> Vec<KineticLink> {
        self.links.clone()
    }
}

struct KineticProvider;

impl crate::BlockCapabilityProvider<dyn KineticHandler> for KineticProvider {
    fn provide(
        &self,
        _: &mut dyn ServerHost,
        at: crate::BlockSide,
    ) -> Option<Box<dyn KineticHandler>> {
        WALK.with(|world| {
            let mut world = world.borrow_mut();
            world.queried.insert(at.pos);
            world.blocks.get(&at.pos).map(|block| {
                Box::new(LinkedKinetic {
                    node: block.node,
                    links: block.links.clone(),
                }) as Box<dyn KineticHandler>
            })
        })
    }
}

struct WalkProviders;

impl crate::parts::CapabilitiesCapabilityProviders for WalkProviders {
    fn provided(&self, by: crate::ProvidedBy, name: &str) -> bool {
        matches!(by, crate::ProvidedBy::Block) && name == KINETIC.name
    }
    fn block_capability_names(&self) -> Vec<String> {
        vec![KINETIC.name.to_owned()]
    }
    fn block_capability_proxyable(&self, _: &str) -> bool {
        false
    }
    fn block_capability_proxyable_names(&self) -> Vec<String> {
        Vec::new()
    }
    fn mods_switched(&self) -> u64 {
        0
    }
}

impl crate::parts::BlocksCapabilityProviders for WalkProviders {
    fn block_provider(
        &self,
        name: &str,
        _: Option<crate::BlockEntityTypeKey>,
        _: Option<crate::BlockKey>,
        index: &mut u32,
    ) -> Option<(crate::BlockProviderOf, &'static str, bool)> {
        if name != KINETIC.name || *index > 0 {
            return None;
        }
        *index += 1;
        Some((
            crate::BlockProviderOf::KineticHandler(std::sync::Arc::new(KineticProvider)),
            "testmod",
            false,
        ))
    }
}

impl crate::parts::ItemsCapabilityProviders for WalkProviders {
    fn item_provider(
        &self,
        _: &str,
        _: crate::ItemKey,
        _: &mut u32,
    ) -> Option<(crate::ItemProviderOf, &'static str, bool)> {
        None
    }
    fn place_provider(
        &self,
        _: &str,
    ) -> Option<(std::sync::Arc<dyn crate::PlaceProvider>, &'static str)> {
        None
    }
}

impl crate::parts::EntitiesCapabilityProviders for WalkProviders {
    fn entity_provider(
        &self,
        _: &str,
        _: &str,
        _: &mut u32,
    ) -> Option<(crate::EntityProviderOf, &'static str, bool)> {
        None
    }
}

impl crate::parts::DefaultCapabilitiesCapabilityProviders for WalkProviders {
    fn block_container(&self, _: &str) -> Option<crate::ModContainer> {
        None
    }
    fn block_fluids(&self, _: &str) -> Option<crate::ModFluidTanks> {
        None
    }
    fn block_energy(&self, _: &str) -> Option<crate::ModEnergyBuffer> {
        None
    }
    fn block_container_keeps_contents(&self, _: &str) -> bool {
        false
    }
    fn block_container_facing(&self, _: &str) -> Option<String> {
        None
    }
    fn block_energy_facing(&self, _: &str) -> Option<String> {
        None
    }
    fn item_container_provider(
        &self,
        _: &str,
        _: &mut u32,
    ) -> Option<std::sync::Arc<dyn crate::ItemContainerProvider>> {
        None
    }
}

impl crate::CapabilityProviders for WalkProviders {}

static WALK_PROVIDERS: WalkProviders = WalkProviders;

struct WalkHost {
    level: LevelRef,
}

impl crate::Host for WalkHost {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        Some(crate::BackendRef::of(self))
    }
    fn capability_providers(&self) -> &'static dyn crate::CapabilityProviders {
        &WALK_PROVIDERS
    }
}
impl crate::ServerHost for WalkHost {
    fn backend_mut(&mut self) -> Option<crate::BackendMutRef<'_>> {
        Some(crate::BackendMutRef::of(self))
    }
}
impl crate::Backend for WalkHost {}
impl crate::BackendMut for WalkHost {}
impl crate::prelude::LevelsClientBackend for WalkHost {}
impl crate::prelude::LevelsBackend for WalkHost {
    fn level_in_place(&self, level: LevelRef) -> bool {
        level == self.level
    }
    fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<crate::BlockKey> {
        if level != self.level {
            return None;
        }
        WALK.with(|world| {
            world
                .borrow()
                .blocks
                .contains_key(&pos)
                .then_some(crate::BlockKey(1))
        })
    }
}
crate::impl_host_areas!(WalkHost);
crate::impl_server_host_areas!(WalkHost);
crate::impl_backend_areas!(WalkHost, except(levels));
crate::impl_backend_mut_areas!(WalkHost);

#[derive(Clone)]
struct WalkBlock {
    node: KineticNode,
    links: Vec<KineticLink>,
}

struct WalkWorld {
    blocks: BTreeMap<[i32; 3], WalkBlock>,
    queried: BTreeSet<[i32; 3]>,
}

thread_local! {
    static WALK: std::cell::RefCell<WalkWorld> = const {
        std::cell::RefCell::new(WalkWorld {
            blocks: BTreeMap::new(),
            queried: BTreeSet::new(),
        })
    };
}

fn walk_level() -> LevelRef {
    LevelRef::new(crate::WorldEpoch::new(1), crate::DimensionKey::OVERWORLD)
}

fn reset_walk(blocks: &[([i32; 3], KineticNode, Vec<KineticLink>)]) -> WalkHost {
    WALK.with(|world| {
        let mut world = world.borrow_mut();
        world.blocks.clear();
        world.queried.clear();
        for (pos, node, links) in blocks {
            world.blocks.insert(
                *pos,
                WalkBlock {
                    node: *node,
                    links: links.clone(),
                },
            );
        }
    });
    WalkHost {
        level: walk_level(),
    }
}

fn queried_positions() -> BTreeSet<[i32; 3]> {
    WALK.with(|world| world.borrow().queried.clone())
}

#[test]
fn a_belted_motor_resolves_the_same_from_either_end() {
    let mut host = reset_walk(&[
        (
            [0, 0, 0],
            motor().consuming(10.0),
            vec![KineticLink::new([6, 0, 0], 1.0)],
        ),
        ([6, 0, 0], shaft(), vec![KineticLink::new([0, 0, 0], 1.0)]),
        ([7, 0, 0], mill(), Vec::new()),
    ]);
    let level = host.level;
    let near = kinetic_info_at(&mut host, level, [0, 0, 0]).expect("the motor");
    let far = kinetic_info_at(&mut host, level, [7, 0, 0]).expect("the millstone");
    assert_eq!(near.signed_speed_rpm, 64.0);
    assert_eq!(far.signed_speed_rpm, 64.0);
    assert_eq!(near.stress_capacity, 100.0);
    assert_eq!(far.stress_capacity, 100.0);
    assert_eq!(near.stress_impact, 30.0);
    assert_eq!(far.stress_impact, 30.0);
    assert_eq!(near.node_count, 3);
    assert_eq!(far.node_count, 3);
    assert!(near.powered);
    assert!(far.powered);
    assert!(!near.conflicted);
    assert!(!far.conflicted);
}

#[test]
fn a_crossed_discovered_belt_reverses_the_far_side() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([6, 0, 0], -1.0)]),
        ([6, 0, 0], shaft(), vec![KineticLink::new([0, 0, 0], -1.0)]),
    ]);
    let level = host.level;
    assert_eq!(kinetic_speed_at(&mut host, level, [0, 0, 0]), 64.0);
    assert_eq!(kinetic_speed_at(&mut host, level, [6, 0, 0]), -64.0);
}

#[test]
fn a_discovered_ratio_scales_the_far_side() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([6, 0, 0], 2.0)]),
        ([6, 0, 0], shaft(), vec![KineticLink::new([0, 0, 0], 0.5)]),
    ]);
    let level = host.level;
    assert_eq!(kinetic_speed_at(&mut host, level, [0, 0, 0]), 64.0);
    assert_eq!(kinetic_speed_at(&mut host, level, [6, 0, 0]), 128.0);
    let far = kinetic_info_at(&mut host, level, [6, 0, 0]).expect("the far pulley");
    assert_eq!(far.node_count, 2);
    assert!(!far.conflicted);
}

#[test]
fn a_both_ends_statement_applies_once() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([6, 0, 0], 1.0)]),
        ([6, 0, 0], shaft(), vec![KineticLink::new([0, 0, 0], 1.0)]),
    ]);
    let level = host.level;
    let graph = kinetic_graph_at(&mut host, level, [0, 0, 0]).expect("the walk");
    assert_eq!(graph.resolve_at([6, 0, 0]).expect("far").node_count, 2);
    assert_eq!(graph.speed_at([6, 0, 0]), 64.0);
    assert!(!graph.resolve_at([0, 0, 0]).expect("near").conflicted);
}

#[test]
fn non_reciprocal_both_ends_statements_conflict_from_both_ends() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([6, 0, 0], 2.0)]),
        ([6, 0, 0], shaft(), vec![KineticLink::new([0, 0, 0], 2.0)]),
    ]);
    let level = host.level;
    for pos in [[0, 0, 0], [6, 0, 0]] {
        let info = kinetic_info_at(&mut host, level, pos).expect("a pulley");
        assert!(info.conflicted, "{pos:?}");
        assert_eq!(info.signed_speed_rpm, 0.0);
        assert_eq!(info.node_count, 2);
    }
}

#[test]
fn unilateral_links_are_ignored_and_conflicts_leave_with_the_link() {
    let a = [0, 0, 0];
    let b = [6, 0, 0];
    let mut host = reset_walk(&[
        (a, motor(), vec![KineticLink::new(b, 1.0)]),
        (b, shaft(), vec![]),
    ]);
    let level = host.level;
    for pos in [a, b] {
        assert_eq!(
            kinetic_info_at(&mut host, level, pos).unwrap().node_count,
            1
        );
    }
    let mut host = reset_walk(&[
        (
            a,
            motor(),
            vec![KineticLink::new(b, 1.0), KineticLink::new(b, 2.0)],
        ),
        (b, shaft(), vec![KineticLink::new(a, 1.0)]),
    ]);
    let mut graph = kinetic_graph_at(&mut host, level, b).unwrap();
    assert!(graph.resolve_at(a).unwrap().conflicted);
    let mut removed = graph.clone();
    removed.remove(b);
    assert_eq!(removed.speed_at(a), 64.0);
    graph.unlink(b, a);
    assert_eq!(graph.speed_at(a), 64.0);
}

#[test]
fn unconfirmed_partners_neither_expand_nor_spend_the_walk_budget() {
    let b = [1000, 0, 0];
    let neighbor = [1001, 0, 0];
    // More than the walk limit in proposals, all pointing at an unrelated shaft.
    let mut blocks: Vec<_> = (0..257)
        .map(|x| ([x, 0, 0], shaft(), vec![KineticLink::new(b, 1.0); 64]))
        .collect();
    blocks[0].1 = motor();
    blocks.push((b, shaft(), vec![]));
    blocks.push((neighbor, mill(), vec![]));
    let mut host = reset_walk(&blocks);
    let level = host.level;
    let graph = kinetic_graph_at(&mut host, level, [0, 0, 0])
        .expect("unconfirmed proposals consume no link budget");
    assert_eq!(graph.speed_at([256, 0, 0]), 64.0);
    assert!(!graph.contains(b));
    assert!(!graph.contains(neighbor));
    assert!(!queried_positions().contains(&neighbor));
}

#[test]
fn link_discovery_bounds_partner_queries_per_node() {
    let links = (1..=65)
        .map(|i| KineticLink::new([10 * i, 0, 0], 1.0))
        .collect();
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), links),
        ([650, 0, 0], mill(), vec![KineticLink::new([0, 0, 0], 1.0)]),
    ]);
    let level = host.level;
    assert_eq!(
        kinetic_info_at(&mut host, level, [0, 0, 0])
            .unwrap()
            .node_count,
        1
    );
    assert!(!queried_positions().contains(&[650, 0, 0]));
}

#[test]
fn a_missing_partner_leaves_the_reachable_side_alone() {
    let mut host = reset_walk(&[([0, 0, 0], motor(), vec![KineticLink::new([6, 0, 0], 1.0)])]);
    let level = host.level;
    let info = kinetic_info_at(&mut host, level, [0, 0, 0]).expect("the motor");
    assert_eq!(info.node_count, 1);
    assert_eq!(info.signed_speed_rpm, 64.0);
    assert!(info.powered);
    assert!(kinetic_info_at(&mut host, level, [6, 0, 0]).is_none());
}

#[test]
fn an_invalid_statement_is_skipped_while_other_links_apply() {
    let mut host = reset_walk(&[
        (
            [0, 0, 0],
            motor(),
            vec![
                KineticLink::new([0, 0, 0], 1.0),
                KineticLink::new([6, 0, 0], f32::NAN),
                KineticLink::new([8, 0, 0], 1.0),
            ],
        ),
        ([8, 0, 0], mill(), vec![KineticLink::new([0, 0, 0], 1.0)]),
    ]);
    let level = host.level;
    let near = kinetic_info_at(&mut host, level, [0, 0, 0]).expect("the stating motor");
    assert_eq!(near.signed_speed_rpm, 64.0);
    assert_eq!(near.node_count, 2);
    assert_eq!(near.stress_impact, 20.0);
    assert!(!near.conflicted);
    let far = kinetic_info_at(&mut host, level, [8, 0, 0]).expect("the far mill");
    assert_eq!(far.signed_speed_rpm, 64.0);
    assert_eq!(far.node_count, 2);
    assert_eq!(far.stress_impact, 20.0);
    assert!(!far.conflicted);
}

#[test]
fn a_consistent_belt_cycle_terminates_and_resolves() {
    let mut host = reset_walk(&[
        (
            [0, 0, 0],
            motor(),
            vec![
                KineticLink::new([6, 0, 0], 1.0),
                KineticLink::new([7, 0, 0], 1.0),
            ],
        ),
        ([1, 0, 0], shaft(), Vec::new()),
        (
            [6, 0, 0],
            shaft(),
            vec![
                KineticLink::new([7, 0, 0], 1.0),
                KineticLink::new([0, 0, 0], 1.0),
            ],
        ),
        (
            [7, 0, 0],
            shaft(),
            vec![
                KineticLink::new([0, 0, 0], 1.0),
                KineticLink::new([6, 0, 0], 1.0),
            ],
        ),
    ]);
    let level = host.level;
    let info = kinetic_info_at(&mut host, level, [1, 0, 0]).expect("the cycle");
    assert_eq!(info.node_count, 4);
    assert_eq!(info.signed_speed_rpm, 64.0);
    assert!(!info.conflicted);
}

#[test]
fn an_inconsistent_belt_cycle_conflicts() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([7, 0, 0], -1.0)]),
        ([1, 0, 0], shaft(), vec![KineticLink::new([6, 0, 0], 1.0)]),
        ([6, 0, 0], shaft(), vec![KineticLink::new([1, 0, 0], 1.0)]),
        ([7, 0, 0], shaft(), vec![KineticLink::new([0, 0, 0], -1.0)]),
    ]);
    let level = host.level;
    let info = kinetic_info_at(&mut host, level, [1, 0, 0]).expect("the cycle");
    assert_eq!(info.node_count, 4);
    assert!(info.conflicted);
    assert_eq!(info.signed_speed_rpm, 0.0);
}

#[test]
fn disagreeing_sources_across_a_belt_conflict() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([6, 0, 0], 1.0)]),
        (
            [6, 0, 0],
            KineticNode::shaft(Direction::East).generating(-64.0, 100.0),
            vec![KineticLink::new([0, 0, 0], 1.0)],
        ),
    ]);
    let level = host.level;
    for pos in [[0, 0, 0], [6, 0, 0]] {
        let info = kinetic_info_at(&mut host, level, pos).expect("a source");
        assert!(info.conflicted, "{pos:?}");
        assert_eq!(info.signed_speed_rpm, 0.0);
    }
}

#[test]
fn an_adjacency_only_walk_resolves_as_before() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), Vec::new()),
        ([1, 0, 0], shaft(), Vec::new()),
        ([2, 0, 0], shaft(), Vec::new()),
    ]);
    let level = host.level;
    let info = kinetic_info_at(&mut host, level, [2, 0, 0]).expect("the far shaft");
    assert_eq!(info.signed_speed_rpm, 64.0);
    assert_eq!(info.node_count, 3);
    assert!(info.powered);
    assert!(!info.conflicted);
}

#[test]
fn a_long_belt_adds_no_lookups_under_the_span() {
    let mut host = reset_walk(&[
        ([0, 0, 0], motor(), vec![KineticLink::new([10, 0, 0], 1.0)]),
        ([10, 0, 0], mill(), vec![KineticLink::new([0, 0, 0], 1.0)]),
    ]);
    let level = host.level;
    let info = kinetic_info_at(&mut host, level, [0, 0, 0]).expect("the motor");
    assert_eq!(info.node_count, 2);
    assert_eq!(info.signed_speed_rpm, 64.0);
    let queried = queried_positions();
    for x in 2..9 {
        assert!(
            !queried.contains(&[x, 0, 0]),
            "the gap block {x} was queried"
        );
    }
    assert!(queried.contains(&[0, 0, 0]));
    assert!(queried.contains(&[10, 0, 0]));
}
