//! A splitscreen player joining or leaving keeps the thread's parts and cauldron table, which
//! every player's game on it reads. Prepared resources only.
use crate::game::{
    Audio, Game, Options, Progress, Screen, Settings, execution_role::ExecutionRole,
    load_resources, native_entity_refs::tests::run_fresh_cases,
};
use horizon_client::{cauldron::Outcome, chunk::Chunk, items::ItemStack};
use mod_api::{
    CauldronDecision, CauldronFire, CauldronPlan, CauldronUse, Hooks, Host, Interaction,
    IsCombineRepairableEvent, ItemPart, LoopContext, ModEntry, RegisterCauldronInteractionEvent,
    Registrar, RegistrationContext, ServerHost,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A part on the planks tag, counting how often a game asks it.
#[derive(Clone)]
struct Part(Arc<AtomicUsize>);

#[mod_api::horizon_part]
impl ItemPart for Part {
    fn is_combine_repairable(&self, _: &dyn LoopContext, _: &mut IsCombineRepairableEvent<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// What a stick does in a cauldron: a client asks only whether a mod has an answer there.
struct Stir;

impl Interaction for Stir {
    fn decide(&self, _: &dyn Host, _: &CauldronUse) -> CauldronDecision {
        CauldronDecision::Consume
    }
    fn fire(&self, _: &mut dyn ServerHost, _: &CauldronUse, _: &CauldronPlan) -> CauldronFire {
        CauldronFire::Applied
    }
}

struct Mod(Part);

#[mod_api::__subscriptions]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        // By tag: these are the parts only a world's own table holds.
        r.item_part_tag("minecraft:planks", self.0.clone());
    }
    fn register_cauldron_interaction(
        &self,
        _: &RegistrationContext,
        event: &mut RegisterCauldronInteractionEvent<'_>,
    ) {
        event
            .interactions
            .register(
                mod_api::__private::block_key("minecraft:cauldron").unwrap(),
                mod_api::__private::item_key("minecraft:stick").unwrap(),
                Arc::new(Stir),
            )
            .unwrap();
    }
}

/// A game on a server's connection, its mods' parts resolved; a splitscreen player's is
/// made as `start_guest` makes it.
pub(super) fn connected(name: &str, split_guest: bool) -> Game<'static> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    options.split_guest = split_guest;
    let res = Box::leak(Box::new(loaded.resources));
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root,
        )),
        None,
    )
    .unwrap();
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    // The far end stays open: the connection is live while the game is.
    std::mem::forget(server);
    game.connect_local(client, name).unwrap();
    game.title = None;
    game.screen = Screen::Playing;
    game
}

/// How many times `game` asks the planks' part for one combine.
fn asks(game: &Game<'_>, asked: &AtomicUsize) -> usize {
    let before = asked.load(Ordering::Relaxed);
    let planks = ItemStack::new("minecraft:oak_planks", 1);
    let mut repairable = false;
    crate::game::native_item_menu_parts::is_combine_repairable(
        &game.loop_context,
        &planks,
        &mut repairable,
    );
    asked.load(Ordering::Relaxed) - before
}

/// Where `place_cauldron` puts one.
const CAULDRON: [i32; 3] = [0, 64, 0];

fn place_cauldron(game: &mut Game<'_>) {
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let id = game
        .pack
        .assets
        .registry
        .default_state("minecraft:cauldron")
        .unwrap();
    game.world.set(0, 64, 0, id).unwrap();
}

/// What `game` predicts for a stick used on the cauldron: `Pass` without the mod's answer.
fn stick_on_cauldron(game: &Game<'_>) -> Outcome {
    let stick = ItemStack::new("minecraft:stick", 1);
    game.cauldron_outcome(CAULDRON, Some(&stick))
}

/// P1 in its world with the part resolved, in a fresh process.
fn with_first_player(case: &str, test: impl FnOnce(&mut Game<'static>, &AtomicUsize)) {
    if run_fresh_cases(
        &format!("game::split::players::shared_parts_tests::{case}"),
        "HORIZON_SPLIT_PARTS_CASE",
        &["1"],
    ) {
        return;
    }
    crate::entry::install_client_hooks();
    let asked = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "split-parts",
        Box::new(Mod(Part(asked.clone()))),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        let mut p1 = connected("P1", false);
        p1.resolve_parts().unwrap();
        assert_eq!(asks(&p1, &asked), 1, "P1 alone");
        test(&mut p1, &asked);
    });
}

#[test]
#[ignore = "daily"]
fn a_joining_player_keeps_p1s_parts() {
    with_first_player("a_joining_player_keeps_p1s_parts", |p1, asked| {
        // Still on its profile page: no world of its own yet.
        let _guest = connected("P2", true);
        assert_eq!(asks(p1, asked), 1, "after a player joins");
    });
}

#[test]
#[ignore = "daily"]
fn a_leaving_player_keeps_p1s_parts_and_cauldrons() {
    with_first_player(
        "a_leaving_player_keeps_p1s_parts_and_cauldrons",
        |p1, asked| {
            place_cauldron(p1);
            let mut guest = connected("P2", true);
            guest.resolve_parts().unwrap();
            assert_eq!(stick_on_cauldron(p1), Outcome::Consume, "with two players");
            guest.leave_server(None).unwrap();
            assert_eq!(
                stick_on_cauldron(p1),
                Outcome::Consume,
                "the mod's cauldron answer, after a player leaves"
            );
            assert_eq!(asks(p1, asked), 1, "the parts, after a player leaves");
        },
    );
}
