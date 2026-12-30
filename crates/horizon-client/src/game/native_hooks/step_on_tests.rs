#![cfg(test)]
//! Real moves on the local copy and on an integrated server, including a guest's two passes.
use crate::game::api_values::TryIntoApi;
use crate::game::execution_role::ExecutionRole;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_role};
use crate::game::native_item_places::tests::{guest, open_to_lan};
use crate::game::{Game, native_hooks::install_block_contact_hooks};
use horizon_client::block_contact::{in_client_level, in_level};
use horizon_client::motion::{MotionWorld, PlayerMotion};
use horizon_client::{chunk::Chunk, entities::ItemEntity, items::ItemStack};
use horizon_core::{geometry::Vec3, position::BlockPos};
use mod_api::{BlockPart, Hooks, StepOnEvent};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const PLAIN: &str = "steps:plain";
const PAD: &str = "steps:pad";
const OVERWORLD: &str = "minecraft:overworld";

#[derive(Debug, PartialEq)]
enum Heard {
    Legacy(i32, [i32; 3]),
    Step {
        client: bool,
        entity: mod_api::EntityRef,
        kind: String,
        state: mod_api::BlockState,
        pos: BlockPos,
        body: mod_api::SweptEntity,
        velocity: [f64; 3],
        stuck: [f64; 3],
    },
    Inside(bool, [f64; 3]),
}

#[derive(Clone, Default)]
struct Probe(Arc<Mutex<Vec<Heard>>>);
impl Probe {
    fn take(&self) -> Vec<Heard> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

struct Slow;
#[mod_api::horizon_part]
impl BlockPart for Slow {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        event.velocity[0] *= 0.5;
        *event.stuck = [0.5; 3];
        event.damage = 1.5;
    }
}

static PANICKED: AtomicBool = AtomicBool::new(false);
struct Panics;
#[mod_api::horizon_part]
impl BlockPart for Panics {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        event.entity = mod_api::EntityRef::new(mod_api::WorldEpoch::new(0), u32::MAX);
        event.client_side = !event.client_side;
        *event.velocity = [99.0; 3];
        *event.stuck = [1.0; 3];
        event.damage = 100.0;
        PANICKED.store(true, Ordering::Relaxed);
        panic!("a part panicked after editing the step");
    }
}

struct Consume;
#[mod_api::horizon_part]
impl BlockPart for Consume {
    fn item_after_vertical_collision(
        &self,
        _: mod_api::HostSide,
        _: &mut mod_api::ItemAfterVerticalCollisionEvent<'_>,
    ) -> mod_api::Flow {
        mod_api::Flow::Cancel
    }
}

struct BadSpeed;
#[mod_api::horizon_part]
impl BlockPart for BadSpeed {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        event.velocity[1] = f64::NAN;
        *event.stuck = [0.25; 3];
        event.damage = 3.0;
    }
}

struct BadStuck;
#[mod_api::horizon_part]
impl BlockPart for BadStuck {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        event.stuck[2] = -1.0;
        event.velocity[0] = 9.0;
        event.damage = 4.0;
    }
}

struct BadDamage;
#[mod_api::horizon_part]
impl BlockPart for BadDamage {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        *event.stuck = [0.125; 3];
        event.velocity[0] = 8.0;
        event.damage = f32::INFINITY;
    }
}

#[mod_api::horizon_part]
impl BlockPart for Probe {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        self.0.lock().unwrap().push(Heard::Step {
            client: event.client_side,
            entity: event.entity,
            kind: event.kind.to_owned(),
            state: event.state,
            pos: event.pos,
            body: event.body,
            velocity: *event.velocity,
            stuck: *event.stuck,
        });
        // The immovable mannequin stays perfectly still across ticks.
        if event.kind != "minecraft:mannequin" {
            event.velocity[0] += 0.125;
            event.stuck[1] *= 0.5;
            event.damage += 0.5;
        }
    }

    fn entity_inside(
        &self,
        host: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::EntityInsideEvent<'_>,
    ) {
        self.0.lock().unwrap().push(Heard::Inside(
            host.is_client_side(),
            host.swept_entity().unwrap().velocity,
        ));
        event.run_after(
            mod_api::InsideEffect::Freeze,
            mod_api::EntityWrite::Push([0.25, 0.0, 0.0]),
        );
    }
}

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        for name in [PLAIN, PAD] {
            event
                .blocks
                .push(mod_api::Block::new(name, "minecraft:stone"));
        }
    }

    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        for name in [PAD, "minecraft:stone"] {
            let key = r.block_key(name);
            if name == PAD {
                r.block_part(key, Consume);
            }
            r.block_part(key, Slow);
            r.block_part(key, Panics);
            r.block_part(key, BadSpeed);
            r.block_part(key, BadStuck);
            r.block_part(key, BadDamage);
            r.block_part(key, self.clone());
        }
        // Walking through grass should fire only its inside callback.
        for name in ["minecraft:short_grass", "minecraft:glass"] {
            let key = r.block_key(name);
            r.block_part(key, self.clone());
        }
    }

    fn block_step_on(&self, event: &mut mod_api::BlockStepOnEvent<'_>) {
        self.0
            .lock()
            .unwrap()
            .push(Heard::Legacy(event.entity, event.position));
    }
}

#[derive(Clone, Copy)]
enum Pass {
    Contacts,
    Movement,
    Replay,
}

fn player_step(game: &mut Game<'_>, client: bool, pass: Pass) -> PlayerMotion {
    let at = Vec3::new(8.25, 64.0, 8.5);
    let mut player = PlayerMotion::new(game.motion, at).unwrap();
    player.entity_id = 42;
    player.client_side = client || matches!(pass, Pass::Replay);
    player.old_position = at;
    player.ground.on_ground = true;
    player.velocity = Vec3::new(0.25, -0.1, 0.0);
    if matches!(pass, Pass::Contacts) {
        player.fall_distance = 6.0;
    }
    let mut run = |game: &mut Game<'_>| {
        let mut world = MotionWorld {
            tag_items: None,
            block_registries: Some(&game.pack.block_registries),
            loop_context: &game.loop_context,
            damage_hooks: &game.damage_hooks,
            entities: &[],
            player: &mut player,
            scene: &mut game.world,
            assets: &game.pack.assets,
            collision_binding: game.collision,
            resources: game.motion,
            health: &game.health_resources,
        };
        match pass {
            Pass::Replay => world.replayed_tick(Default::default(), false).unwrap(),
            Pass::Movement => world.movement_tick([0.0; 3]).unwrap(),
            Pass::Contacts if client => world.apply_effects_from_blocks().unwrap(),
            Pass::Contacts => {
                world.server_stuck_in_blocks(at).unwrap();
                world.server_block_damage(at).unwrap();
            }
        }
    };
    if client {
        in_client_level(OVERWORLD, || game.with_client_motion_random(run));
    } else {
        in_level(Some(OVERWORLD), || run(game));
    }
    player
}

fn check_contacts(game: &mut Game<'_>, client: bool, probe: &Probe) {
    install_block_contact_hooks();
    if !client {
        open_to_lan(game);
        game.options.dedicated = None;
    }
    // The test fixture opens the lifecycle directly. Publish the same epoch
    // to the simulation that a regular world open supplies.
    game.refresh_prediction_epoch();
    let epoch = game.native_lifecycle.epoch().unwrap();
    game.streaming
        .insert_remote(&mut game.world, Chunk::empty(0, 0));
    let registry = game.pack.assets.registry.clone();
    let state = |name| registry.default_state(name).unwrap();
    let set = |game: &mut Game<'_>, y, name| {
        game.world.set(8, y, 8, state(name)).unwrap();
    };
    set(game, 63, PLAIN);
    let player = player_step(game, client, Pass::Contacts);
    assert_eq!(player.velocity, Vec3::new(0.25, -0.1, 0.0));
    assert_eq!(player.stuck_multiplier, Vec3::ZERO);
    assert_eq!(player.health.health(), 20.0);
    assert_eq!(
        probe.take(),
        if client {
            vec![]
        } else {
            vec![Heard::Legacy(42, [8, 63, 8])]
        }
    );

    set(game, 63, PAD);
    if client {
        // Until a remote server confirms matching mods, keep vanilla movement.
        Arc::make_mut(&mut game.loop_context).prediction_epoch = None;
        let player = player_step(game, true, Pass::Contacts);
        assert!(probe.take().is_empty());
        assert_eq!(player.velocity, Vec3::new(0.25, -0.1, 0.0));
        assert_eq!(player.stuck_multiplier, Vec3::ZERO);
        game.refresh_prediction_epoch();
    }
    set(game, 64, "minecraft:short_grass");
    for pass in [Pass::Movement, Pass::Contacts, Pass::Replay] {
        if client && matches!(pass, Pass::Replay) {
            continue;
        }
        let player = player_step(game, client, pass);
        // Replaying the guest's movement inside the server level is prediction.
        let prediction = client || matches!(pass, Pass::Replay);
        let mut contacts = probe.take();
        if !prediction {
            assert_eq!(contacts.remove(0), Heard::Legacy(42, [8, 63, 8]));
        }
        let [Heard::Step { body, .. }, Heard::Inside(_, _)] = contacts.as_slice() else {
            panic!("expected one step before one inside contact: {contacts:?}");
        };
        if !matches!(pass, Pass::Contacts) {
            assert!(player.position.x > 8.25);
            assert_eq!(body.position, [player.position.x, 64.0, 8.5]);
        } else {
            assert_eq!(body.fall_distance, 6.0);
            assert_eq!(player.fall_distance, 6.0, "step does not reset a fall");
        }
        let [vx, vy, vz] = body.velocity;
        assert_eq!(
            contacts,
            [
                Heard::Step {
                    client: prediction,
                    entity: mod_api::EntityRef::new(epoch, 42),
                    kind: "minecraft:player".into(),
                    state: state(PAD).try_into_api().unwrap(),
                    pos: BlockPos::new(8, 63, 8),
                    body: *body,
                    velocity: [vx * 0.5, vy, vz],
                    stuck: [0.5; 3],
                },
                Heard::Inside(prediction, [vx * 0.5 + 0.125, vy, vz]),
            ]
        );
        assert_eq!(player.velocity.x, vx * 0.5 + 0.125 + 0.25);
        assert_eq!(player.stuck_multiplier, Vec3::new(0.5, 0.25, 0.5));
        assert_eq!(player.health.health(), if prediction { 20.0 } else { 18.0 });
    }

    // The item's own move collides with the floor on each side. Its next-move
    // multiplier must survive settling, and the vanilla block gets no legacy notice.
    set(game, 63, "minecraft:stone");
    set(game, 64, "minecraft:air");
    let mut item = ItemEntity::new(
        91,
        ItemStack::new("minecraft:stone", 1),
        Vec3::new(8.25, 64.0, 8.5),
        Vec3::new(0.25, -0.1, 0.0),
        0.0,
    );
    in_level((!client).then_some(OVERWORLD), || {
        game.tick_item_with_block_contacts(&mut item, None, &[], client, &mut |_| {});
    });
    assert_eq!(item.position.x, 8.5);
    assert_eq!(item.stuck, Vec3::new(0.5, 0.25, 0.5));
    assert_eq!(item.health, if client { 5 } else { 3 });
    assert!(matches!(
        probe.take().as_slice(),
        [Heard::Step { client: side, entity, kind, body, .. }]
            if *side == client && *entity == mod_api::EntityRef::new(epoch, 91)
                && kind == "minecraft:item" && !body.living
    ));

    if !client {
        check_server_entities(game, probe);
        let mut guest = guest(1);
        guest.position = [8.5, 64.0, 8.5];
        guest.loaded = true;
        guest.load_timeout = 0;
        guest.on_ground = true;
        let id = guest.entity_id;
        let mut motion = PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap();
        motion.entity_id = id;
        guest.motion = Some(Box::new(motion));
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        game.guest_server_tick(1);
        let guest = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(guest.motion.as_ref().unwrap().health.health(), 18.0);
        assert!(matches!(
            probe.take().as_slice(),
            [Heard::Step { client: false, entity, .. }]
                if *entity == mod_api::EntityRef::new(epoch, id as u32)
        ));
    }
}

fn check_server_entities(game: &mut Game<'_>, probe: &Probe) {
    game.tickets.update(None);
    game.ticked_entities_through = u32::MAX;
    let at = Vec3::new(8.5, 64.0, 8.5);
    let boxed = horizon_client::item_data::parse_stack(
        r#"{id:"minecraft:shulker_box",count:1,components:{"minecraft:container":[
            {slot:0,item:{id:"minecraft:dirt",count:2}}]}}"#,
    )
    .unwrap()
    .unwrap();
    let registry = game.pack.assets.registry.clone();
    let land_box = |game: &mut Game<'_>, id, floor, health| {
        game.world
            .set(8, 63, 8, registry.default_state(floor).unwrap())
            .unwrap();
        let mut item = ItemEntity::new(
            id,
            boxed.clone(),
            Vec3::new(8.5, 64.1, 8.5),
            Vec3::new(0.0, -0.3, 0.0),
            0.0,
        );
        item.health = health;
        game.dropped.push(item);
        in_level(Some(OVERWORLD), || game.tick_items());
    };
    // Only the pad consumes the landing box. On stone the same step damage
    // kills it and spills the contents.
    land_box(game, 94, PAD, 2);
    assert!(probe.take().is_empty(), "consumed item must not step");
    assert!(game.dropped.is_empty(), "consumed box must not spill");
    // A box loaded with `Health` 0 lives until that step.
    for (box_id, health) in [(92, 2), (95, 0)] {
        land_box(game, box_id, "minecraft:stone", health);
        assert!(matches!(
            probe.take().as_slice(),
            [Heard::Step { entity, client: false, .. }] if entity.id() == box_id
        ));
        assert_eq!(game.dropped.len(), 1);
        let spilled = &game.dropped[0];
        assert_eq!(spilled.stack.item.as_ref(), "minecraft:dirt");
        assert_eq!(spilled.stack.count, 2);
        if health > 0 {
            game.dropped.clear();
        }
    }

    // Repeating the same tick may skip an inert vanilla floor. The glass
    // listener still has to see a stationary mannequin on every tick.
    game.world
        .set(8, 63, 8, registry.default_state("minecraft:glass").unwrap())
        .unwrap();
    let kind = game
        .res
        .mob_types()
        .get("minecraft:mannequin")
        .unwrap()
        .clone();
    let mut mannequin = horizon_client::mobs::Mob::new(93, kind, at, 0.0);
    mannequin.no_gravity = true;
    mannequin.on_ground = true;
    mannequin.invulnerable_flag = true;
    mannequin.extra.immovable = true;
    game.mobs.push(mannequin);
    for _ in 0..3 {
        in_level(Some(OVERWORLD), || game.tick_creature_entities().unwrap());
        assert!(matches!(
            probe.take().as_slice(),
            [Heard::Step { entity, client: false, kind, body, .. }]
                if entity.id() == 93 && kind == "minecraft:mannequin" && body.living
        ));
    }
    // A column at the feet acts after the step. Its surface pull should
    // change the mob's motion without leaking into the contact snapshot.
    let column = registry.default_state("minecraft:bubble_column").unwrap();
    game.world.set(8, 64, 8, column).unwrap();
    in_level(Some(OVERWORLD), || game.tick_creature_entities().unwrap());
    assert!(matches!(
        probe.take().as_slice(),
        [Heard::Step { entity, body, .. }] if entity.id() == 93 && body.velocity[1] == 0.0
    ));
    assert_ne!(game.mobs[0].velocity.y, 0.0);
    game.world
        .set(8, 64, 8, registry.default_state("minecraft:air").unwrap())
        .unwrap();
    game.world
        .set(8, 63, 8, registry.default_state("minecraft:stone").unwrap())
        .unwrap();
}

#[test]
#[ignore = "daily"]
fn step_parts_predict_and_commit_before_inside() {
    const CASE: &str = "HORIZON_STEP_PART_CASE";
    if run_fresh_cases(
        "game::native_hooks::step_on_tests::step_parts_predict_and_commit_before_inside",
        CASE,
        &["client", "server"],
    ) {
        return;
    }
    if std::env::var(CASE).unwrap() == "client" {
        run_contacts(true);
        return;
    }

    // Only the isolated server case installs the process-wide panic hook.
    // A panic after editing must neither crash the server nor write a report.
    let home = tempfile::tempdir().unwrap();
    let previous = std::panic::take_hook();
    horizon_client::crash::install(home.path().to_path_buf(), "client");
    let result = std::thread::Builder::new()
        .name(horizon_client::crash::INTEGRATED_SERVER_THREAD.into())
        .stack_size(crate::game::integrated::server_thread_stack())
        .spawn(|| run_contacts(false))
        .unwrap()
        .join();
    std::panic::set_hook(previous);
    result.unwrap();
    assert!(PANICKED.load(Ordering::Relaxed));
    assert!(!horizon_client::crash::server_crashed());
    assert!(!home.path().join("crash-reports").exists());
}

fn run_contacts(client: bool) {
    let probe = Probe::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("steps", Box::new(probe.clone()))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    let role = if client {
        ExecutionRole::Client
    } else {
        ExecutionRole::IntegratedServer
    };
    with_game_role(root, role, |game| check_contacts(game, client, &probe));
}
