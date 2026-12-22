//! Read-only victim and causing entity views (`HitHost::victim`, `HitHost::causing`,
//! `LivingView`) and read-only entity/player attachments during damage hooks.
use horizon_client::effects::{EffectInstance, PlayerEffects};
use horizon_client::fast_hash::FxHashMap;
use horizon_client::health::{DamageContainer, Hurting, LivingBody, PlayerBody, TestLevel, Victim};
use horizon_client::mobs::{Anim, Brain, Damage, DamageKind, Mob, MobType, Part, Species, Who};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_items::items::ItemStack;
use mod_api::{
    AttachmentCodec, AttachmentError, AttachmentType, Attachments, Flow, Hand, Holder, Hooks,
    HurtSource, LevelRandomHost, LivingDamagePostEvent, LivingDamagePreEvent,
    LivingIncomingDamageEvent, ModEntry, WorldEpoch,
};
use std::sync::{Arc, Mutex};

fn encode_i32(v: &i32) -> Result<Compound, AttachmentError> {
    let mut c = Compound::new();
    c.insert("v".into(), Tag::Int(*v));
    Ok(c)
}

fn decode_i32(c: &Compound) -> Result<i32, AttachmentError> {
    match c.get(&JavaString::from("v")) {
        Some(Tag::Int(v)) => Ok(*v),
        _ => Err(AttachmentError::Decode),
    }
}

const MARKER: AttachmentType<i32> = AttachmentType {
    namespace: "hit_view_test",
    name: "marker",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: encode_i32,
        decode: decode_i32,
    }),
    copy_on_death: false,
    sync: true,
};

const ABSENT: AttachmentType<i32> = AttachmentType {
    namespace: "hit_view_test",
    name: "absent",
    default: || 77,
    codec: None,
    copy_on_death: false,
    sync: false,
};

fn mob_type(id: &str, species: Species, max_health: f32) -> Arc<MobType> {
    let part = Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: Vec::new(),
    };
    Arc::new(MobType {
        shadow: None,
        id: id.into(),
        species,
        width: 0.6,
        height: 1.95,
        eye_height: 1.74,
        category: "monster".into(),
        max_health,
        speed: 0.23,
        flying_speed: 0.02,
        attack_damage: 3.0,
        attack_knockback: 0.0,
        follow_range: 35.0,
        step_height: 0.6,
        armor: 2.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Default::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 80,
        flags: Default::default(),
        model: Arc::new(part),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Humanoid { zombie_arms: true },
        sounds: ["", "", ""],
        sound_overrides: Default::default(),
        food: Default::default(),
        tempt: Default::default(),
        passenger_attachments: Vec::new(),
    })
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    id: u32,
    entity_epoch: u64,
    holder: Holder,
    health: Option<f32>,
    absorption: Option<f32>,
    max_health: Option<f32>,
    effect_count: Option<usize>,
    has_speed: bool,
    speed_duration: Option<i32>,
    main_hand: Option<(mod_api::ItemKey, u32)>,
    off_hand: Option<(mod_api::ItemKey, u32)>,
    no_ai: Option<bool>,
    has_marker: Result<bool, AttachmentError>,
    marker: Result<Option<i32>, AttachmentError>,
    set_refused: Result<(), AttachmentError>,
    get_absent_refused: Result<i32, AttachmentError>,
    remove_present_refused: Result<Option<i32>, AttachmentError>,
    remove_absent: Result<Option<i32>, AttachmentError>,
    sync_refused: Result<(), AttachmentError>,
}

fn capture(level: &mut dyn LevelRandomHost, which: bool) -> Option<Snapshot> {
    let hit = level.hit()?;
    let view = if which { hit.victim()? } else { hit.causing()? };
    let id = view.id();
    let entity_epoch = view.entity().epoch().get();
    let holder = view.holder();
    let health = view.health();
    let absorption = view.absorption();
    let max_health = view.max_health();
    let effect_count = view.effects().map(|list| list.len());
    let speed_key = mod_api::__private::effect_key("minecraft:speed");
    let has_speed = speed_key.is_some_and(|key| view.potion_affected(key));
    let speed_duration = speed_key
        .and_then(|key| view.effect(key))
        .map(|e| e.duration);
    let main_hand = view.with_hand_item(Hand::Main, |s| s.map(|i| (i.item(), i.count())));
    let off_hand = view.with_hand_item(Hand::Off, |s| s.map(|i| (i.item(), i.count())));
    let no_ai = view.no_ai();
    Some(Snapshot {
        id,
        entity_epoch,
        holder,
        health,
        absorption,
        max_health,
        effect_count,
        has_speed,
        speed_duration,
        main_hand,
        off_hand,
        no_ai,
        has_marker: MARKER.has(level, holder),
        marker: MARKER.get_existing(level, holder),
        set_refused: MARKER.set(level, holder, 999),
        get_absent_refused: ABSENT.get(level, holder),
        remove_present_refused: MARKER.remove(level, holder),
        remove_absent: ABSENT.remove(level, holder),
        sync_refused: MARKER.sync_data(level, holder),
    })
}

#[derive(Default)]
struct Log {
    entries: Vec<(
        &'static str,
        Option<Snapshot>,
        Option<Snapshot>,
        Result<(), AttachmentError>,
    )>,
}

#[derive(Default)]
struct Inspector(Arc<Mutex<Log>>);

#[mod_api::__subscriptions]
impl Hooks for Inspector {
    fn living_incoming_damage(
        &self,
        level: &mut dyn LevelRandomHost,
        _: &mut LivingIncomingDamageEvent<'_>,
    ) -> Flow {
        let victim = capture(level, true);
        let causing = capture(level, false);
        let level_write = MARKER.set(level, Holder::Level, 11);
        self.0
            .lock()
            .unwrap()
            .entries
            .push(("incoming", victim, causing, level_write));
        Flow::Continue
    }
    fn living_damage_pre(&self, level: &mut dyn LevelRandomHost, _: &mut LivingDamagePreEvent<'_>) {
        let victim = capture(level, true);
        let causing = capture(level, false);
        let level_write = MARKER.set(level, Holder::Level, 22);
        self.0
            .lock()
            .unwrap()
            .entries
            .push(("pre", victim, causing, level_write));
    }
    fn living_damage_post(
        &self,
        level: &mut dyn LevelRandomHost,
        _: &mut LivingDamagePostEvent<'_>,
    ) {
        let victim = capture(level, true);
        let causing = capture(level, false);
        let level_write = MARKER.set(level, Holder::Level, 33);
        self.0
            .lock()
            .unwrap()
            .entries
            .push(("post", victim, causing, level_write));
    }
}

#[test]
fn hit_listeners_read_victim_and_causer_live_and_attachments_read_only() {
    let log = Arc::new(Mutex::new(Log::default()));
    let mods = vec![ModEntry::new(
        "hit-view-test",
        Box::new(Inspector(log.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        super::api_values::register_game_keys(std::iter::empty());
        mod_api::__private::resolve_items([
            "minecraft:iron_sword",
            "minecraft:shield",
            "minecraft:bow",
            "minecraft:diamond_axe",
        ])
        .unwrap();
        let epoch = WorldEpoch::new(42);
        let mut test_level = TestLevel::with_hooks(1, super::native_hooks::DAMAGE_HOOKS);

        let mut victim_mob = Mob::new(
            101,
            mob_type("minecraft:zombie", Species::Zombie, 20.0),
            Vec3::ZERO,
            0.0,
        );
        victim_mob.health = 16.0;
        victim_mob.absorption = 4.0;
        victim_mob.no_ai = true;
        victim_mob
            .extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:iron_sword", 1)));
        victim_mob.extra.set_slot_stack(
            horizon_items::equipment::OFFHAND,
            Some(ItemStack::new("minecraft:shield", 1)),
        );

        let mut causer_mob = Mob::new(
            202,
            mob_type("minecraft:skeleton", Species::Skeleton, 20.0),
            Vec3::ZERO,
            0.0,
        );
        causer_mob.health = 18.0;
        causer_mob.absorption = 0.0;
        causer_mob.no_ai = false;
        causer_mob
            .extra
            .set_main_hand_stack(Some(ItemStack::new("minecraft:bow", 1)));

        let mut entity_attachments: FxHashMap<u32, Attachments> = FxHashMap::default();
        let mut victim_att = Attachments::default();
        MARKER
            .set(&mut victim_att, Holder::Entity(101), 501)
            .unwrap();
        entity_attachments.insert(101, victim_att);
        let mut causer_att = Attachments::default();
        MARKER
            .set(&mut causer_att, Holder::Entity(202), 602)
            .unwrap();
        entity_attachments.insert(202, causer_att);

        let damage = Damage {
            attacker: Some(Who::Mob(202)),
            ..Damage::of(DamageKind::MobAttack)
        };
        let mut container = DamageContainer::new(5.0);
        let victim_pos = Victim {
            position: [0.0; 3],
            view: [0.0, 0.0, 1.0],
        };

        // Case 1: Mob victim + matching mob causer across incoming, pre, post.
        {
            let mut level = test_level
                .level()
                .with_epoch(Some(epoch))
                .with_entity_attachments(&entity_attachments)
                .with_causing(Some(LivingBody::Mob(&causer_mob)));
            assert!(!level.incoming_canceled(
                Hurting::Mob(&victim_mob, &damage),
                victim_pos,
                &mut container,
            ));
            container.enter_pre(5.0);
            level.damage_pre(Hurting::Mob(&victim_mob, &damage), &mut container);
            victim_mob.health = 11.0;
            level.damage_post(Hurting::Mob(&victim_mob, &damage), &container);
        }

        // Case 2: Mismatched causer id (source says 999, lent body is 202) -> causing() is None.
        let mismatched = Damage {
            attacker: Some(Who::Mob(999)),
            ..Damage::of(DamageKind::MobAttack)
        };
        {
            let mut level = test_level
                .level()
                .with_epoch(Some(epoch))
                .with_entity_attachments(&entity_attachments)
                .with_causing(Some(LivingBody::Mob(&causer_mob)));
            level.damage_post(Hurting::Mob(&victim_mob, &mismatched), &container);
        }

        // Case 3: Player victim with Holder::Player(uuid) + mob causer.
        let player_uuid = 13u128;
        let mut player_att = Attachments::default();
        MARKER
            .set(&mut player_att, Holder::Player(player_uuid), 713)
            .unwrap();
        let mut player_effects = PlayerEffects::default();
        if let Some(def) = horizon_client_core::potions::effect("minecraft:speed") {
            player_effects
                .list
                .push(EffectInstance::from_def(def, 200, 1));
        }
        let main_axe = ItemStack::new("minecraft:diamond_axe", 1);
        let player_body = LivingBody::Player(PlayerBody {
            entity_id: 303,
            uuid: Some(player_uuid),
            health: 14.5,
            absorption: 2.0,
            attributes: None,
            effects: Some(&player_effects),
            main_hand: Some(&main_axe),
            off_hand: None,
            attachments: Some(&player_att),
        });
        let player_source = HurtSource {
            damage_type: "minecraft:mob_attack",
            causing: 202,
            direct: 202,
            position: None,
        };
        {
            let mut level = test_level
                .level()
                .with_epoch(Some(epoch))
                .with_entity_attachments(&entity_attachments)
                .with_victim(player_body)
                .with_causing(Some(LivingBody::Mob(&causer_mob)));
            level.damage_post(Hurting::Player(303, player_source), &container);
        }

        // Verify attachments were not mutated by any refused write.
        assert_eq!(
            MARKER.get_existing(
                entity_attachments.get_mut(&101).unwrap(),
                Holder::Entity(101)
            ),
            Ok(Some(501))
        );
        assert_eq!(
            MARKER.get_existing(
                entity_attachments.get_mut(&202).unwrap(),
                Holder::Entity(202)
            ),
            Ok(Some(602))
        );
        assert_eq!(
            MARKER.get_existing(&mut player_att, Holder::Player(player_uuid)),
            Ok(Some(713))
        );

        let entries = &log.lock().unwrap().entries;
        assert_eq!(entries.len(), 5);

        // Incoming sees live pre-damage health 16.0 and causer 202.
        let (phase, v, c, level_write) = &entries[0];
        assert_eq!(*phase, "incoming");
        assert_eq!(*level_write, Ok(()));
        let v = v.as_ref().unwrap();
        assert_eq!(v.id, 101);
        assert_eq!(v.entity_epoch, 42);
        assert_eq!(v.holder, Holder::Entity(101));
        assert_eq!(v.health, Some(16.0));
        assert_eq!(v.absorption, Some(4.0));
        assert_eq!(v.max_health, Some(20.0));
        assert_eq!(
            v.main_hand,
            Some((
                mod_api::__private::item_key("minecraft:iron_sword").unwrap(),
                1
            ))
        );
        assert_eq!(
            v.off_hand,
            Some((mod_api::__private::item_key("minecraft:shield").unwrap(), 1))
        );
        assert_eq!(v.no_ai, Some(true));
        assert_eq!(v.has_marker, Ok(true));
        assert_eq!(v.marker, Ok(Some(501)));
        assert_eq!(v.set_refused, Err(AttachmentError::ReadOnlyHolder));
        assert_eq!(v.get_absent_refused, Err(AttachmentError::ReadOnlyHolder));
        assert_eq!(
            v.remove_present_refused,
            Err(AttachmentError::ReadOnlyHolder)
        );
        assert_eq!(v.remove_absent, Ok(None));
        assert_eq!(v.sync_refused, Err(AttachmentError::ReadOnlyHolder));

        let c = c.as_ref().unwrap();
        assert_eq!(c.id, 202);
        assert_eq!(c.holder, Holder::Entity(202));
        assert_eq!(c.health, Some(18.0));
        assert_eq!(
            c.main_hand,
            Some((mod_api::__private::item_key("minecraft:bow").unwrap(), 1))
        );
        assert_eq!(c.off_hand, None);
        assert_eq!(c.no_ai, Some(false));
        assert_eq!(c.marker, Ok(Some(602)));
        assert_eq!(c.set_refused, Err(AttachmentError::ReadOnlyHolder));

        // Post sees updated live health 11.0 (not a stale copy).
        assert_eq!(entries[2].0, "post");
        assert_eq!(entries[2].1.as_ref().unwrap().health, Some(11.0));

        // Mismatched causer id returns None for causing().
        assert_eq!(entries[3].0, "post");
        assert!(entries[3].1.is_some());
        assert!(entries[3].2.is_none());

        // Player victim exposes Holder::Player(13), live health/absorption/hand/effects, read-only attachments.
        let (_, pv, pc, _) = &entries[4];
        let pv = pv.as_ref().unwrap();
        assert_eq!(pv.id, 303);
        assert_eq!(pv.holder, Holder::Player(player_uuid));
        assert_eq!(pv.health, Some(14.5));
        assert_eq!(pv.absorption, Some(2.0));
        assert_eq!(pv.effect_count, Some(1));
        assert!(pv.has_speed);
        assert_eq!(pv.speed_duration, Some(200));
        assert_eq!(
            pv.main_hand,
            Some((
                mod_api::__private::item_key("minecraft:diamond_axe").unwrap(),
                1
            ))
        );
        assert_eq!(pv.no_ai, None);
        assert_eq!(pv.marker, Ok(Some(713)));
        assert_eq!(pv.set_refused, Err(AttachmentError::ReadOnlyHolder));
        assert_eq!(pv.sync_refused, Err(AttachmentError::ReadOnlyHolder));
        assert_eq!(pc.as_ref().unwrap().id, 202);
    });
}

#[test]
fn heal_and_motion_hooks_receive_live_entity_view() {
    #[derive(Clone, Debug, PartialEq)]
    struct Seen {
        hook: &'static str,
        id: u32,
        health: Option<f32>,
        absorption: Option<f32>,
        max_health: Option<f32>,
        has_speed: bool,
        speed_duration: Option<i32>,
        effect_count: Option<usize>,
        jump_strength: Option<f64>,
        jump_strength_base: Option<f64>,
        no_ai: Option<bool>,
    }

    fn read_view(hook: &'static str, view: &dyn mod_api::LivingEntityView) -> Seen {
        let speed_key = mod_api::__private::effect_key("minecraft:speed");
        Seen {
            hook,
            id: view.id(),
            health: view.health(),
            absorption: view.absorption(),
            max_health: view.max_health(),
            has_speed: speed_key.is_some_and(|key| view.potion_affected(key)),
            speed_duration: speed_key
                .and_then(|key| view.effect(key))
                .map(|e| e.duration),
            effect_count: view.effects().map(|list| list.len()),
            jump_strength: view.attribute_value("minecraft:jump_strength"),
            jump_strength_base: view.attribute_base_value("minecraft:jump_strength"),
            no_ai: view.no_ai(),
        }
    }

    struct Listener(Arc<Mutex<Vec<Seen>>>);
    impl Hooks for Listener {
        fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
            &[
                Some(mod_api::HookId::LivingHeal),
                Some(mod_api::HookId::LivingJumpPower),
                Some(mod_api::HookId::LivingSpeed),
                Some(mod_api::HookId::LivingFlyingSpeed),
            ]
        }
        fn living_heal(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::LivingHealEvent<'_>,
        ) -> Flow {
            self.0
                .lock()
                .unwrap()
                .push(read_view("heal", event.living));
            if event.living.health().is_some_and(|h| h < 15.0) {
                event.amount *= 2.0;
            }
            Flow::Continue
        }
        fn living_jump_power(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::LivingJumpPowerEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(read_view("jump_power", event.living));
            event.power += 0.25;
        }
        fn living_speed(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::LivingSpeedEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(read_view("speed", event.living));
            event.speed += 0.1;
        }
        fn living_flying_speed(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::LivingFlyingSpeedEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(read_view("flying_speed", event.living));
            event.speed += 0.05;
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new(
        "heal-motion-view-test",
        Box::new(Listener(Arc::clone(&seen))),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        super::api_values::register_game_keys(std::iter::empty());
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = Arc::new(
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [
                    {
                        "id": "minecraft:jump_strength",
                        "default": bits(0.42),
                        "min": bits(0.0),
                        "max": bits(32.0),
                        "syncable": true
                    }
                ],
                "entities": {
                    "minecraft:zombie": {
                        "minecraft:jump_strength": bits(0.42)
                    }
                }
            }))
            .expect("catalog"),
        );
        let mut mob = Mob::new(
            101,
            mob_type("minecraft:zombie", Species::Zombie, 20.0),
            Vec3::ZERO,
            0.0,
        );
        mob.health = 12.0;
        mob.absorption = 3.0;
        mob.no_ai = true;
        mob.add_effect("minecraft:speed", 160, 1);

        let loop_ctx = horizon_world::native_load_context::LoadContext::new(
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
            Arc::new(horizon_world::native_load_context::LoadInputs::new(
                Default::default(),
                std::path::PathBuf::new(),
            )),
            [],
        )
        .captured_loop_context(horizon_world::native_load_context::LoopSide::Server)
        .with_attributes(Arc::clone(&catalog));
        let reader = horizon_client_render::api_context::LoopReader(&loop_ctx);
        let api_ctx = reader.context();
        let view = horizon_client::health::LiveEntityView::mob(&mob, loop_ctx.attributes());

        let (mut amount, mut cancel) = (2.0, false);
        mod_api::dispatch_living_heal(&api_ctx, mob.id, &view, &mut amount, &mut cancel);
        assert_eq!(amount, 4.0);
        assert!(!cancel);

        let mut power = 0.42;
        mod_api::dispatch_living_jump_power(&api_ctx, mob.id, &mob.kind.id, &view, &mut power);
        assert!((power - 0.67).abs() < 1e-6);

        let mut speed = 0.23;
        mod_api::dispatch_living_speed(&api_ctx, mob.id, &mob.kind.id, &view, &mut speed);
        assert!((speed - 0.33).abs() < 1e-6);

        let mut flying_speed = 0.02;
        mod_api::dispatch_living_flying_speed(
            &api_ctx,
            mob.id,
            &mob.kind.id,
            &view,
            &mut flying_speed,
        );
        assert!((flying_speed - 0.07).abs() < 1e-6);

        let entries = seen.lock().unwrap().clone();
        assert_eq!(entries.len(), 4);
        for (entry, expected_hook) in entries
            .iter()
            .zip(["heal", "jump_power", "speed", "flying_speed"])
        {
            assert_eq!(entry.hook, expected_hook);
            assert_eq!(entry.id, 101);
            assert_eq!(entry.health, Some(12.0));
            assert_eq!(entry.absorption, Some(3.0));
            assert_eq!(entry.max_health, Some(20.0));
            assert!(entry.has_speed);
            assert_eq!(entry.speed_duration, Some(160));
            assert_eq!(entry.effect_count, Some(1));
            assert_eq!(entry.jump_strength, Some(0.42));
            assert_eq!(entry.jump_strength_base, Some(0.42));
            assert_eq!(entry.no_ai, Some(true));
        }
    });
}
