/// Install parts that answer a block's sound type: glass answers `mymod:block.x.<sound>` at
/// volume 2.0 and pitch 1.5 to every entity and cause, and white wool the same to a player
/// only. Red wool answers a NaN volume, and blue wool events with no namespace. A snow layer
/// answers as glass does, but only when asked at y 64. A torch answers stone's sound type when
/// the block directly beneath it in the level is stone.
pub fn sound_type_game_thread() {
    struct Answer {
        volume: f32,
        prefix: &'static str,
        players_only: bool,
        at_y: Option<i32>,
    }
    #[mod_api::horizon_part]
    impl BlockPart for Answer {
        fn sound_type(&self, _: &dyn LoopContext, event: &mut SoundTypeEvent<'_>) {
            let player = |(_, kind): (u32, &str)| kind == "minecraft:player";
            if self.players_only && !event.entity.is_some_and(player)
                || self.at_y.is_some_and(|y| event.pos.y != y)
            {
                return;
            }
            let event_id =
                |sound: &str| -> std::sync::Arc<str> { format!("{}{sound}", self.prefix).into() };
            *event.sound = BlockSoundType {
                volume: self.volume,
                pitch: 1.5,
                break_sound: event_id("break"),
                step: event_id("step"),
                place: event_id("place"),
                hit: event_id("hit"),
                fall: event_id("fall"),
            };
        }
    }
    struct TorchOnStone;
    #[mod_api::horizon_part]
    impl BlockPart for TorchOnStone {
        fn sound_type_v2(&self, level: LevelSide<'_>, event: &mut SoundTypeV2Event<'_>) {
            let host = match level {
                LevelSide::Server(host) | LevelSide::Client(host) => host,
            };
            let below = [event.pos.x, event.pos.y - 1, event.pos.z];
            let is_stone = host
                .block_state_id("minecraft:stone")
                .is_some_and(|stone| host.block_state(below) == Some(stone));
            if is_stone {
                *event.sound = BlockSoundType {
                    volume: 1.0,
                    pitch: 1.0,
                    break_sound: "minecraft:block.stone.break".into(),
                    step: "minecraft:block.stone.step".into(),
                    place: "minecraft:block.stone.place".into(),
                    hit: "minecraft:block.stone.hit".into(),
                    fall: "minecraft:block.stone.fall".into(),
                };
            }
        }
    }
    struct Layered;
    #[mod_api::horizon_part]
    impl BlockPart for Layered {
        fn sound_type(&self, _: &dyn LoopContext, event: &mut SoundTypeEvent<'_>) {
            event.sound.volume += 1.0;
        }
        fn sound_type_v2(&self, _: LevelSide<'_>, event: &mut SoundTypeV2Event<'_>) {
            event.sound.volume *= 3.0;
            if event.cause == crate::BlockSoundCause::Break {
                event.sound.pitch = f32::NAN;
            }
        }
    }
    struct SoundTypeMod;
    #[mod_api::__subscriptions]
    impl Hooks for SoundTypeMod {
        fn register(&self, r: &mut dyn Registrar, _: &crate::RegistrationContext) {
            let part = |volume, prefix, players_only| Answer {
                volume,
                prefix,
                players_only,
                at_y: None,
            };
            for (block, answer) in [
                ("minecraft:glass", part(2.0, "mymod:block.x.", false)),
                ("minecraft:white_wool", part(2.0, "mymod:block.x.", true)),
                (
                    "minecraft:red_wool",
                    part(f32::NAN, "mymod:block.x.", false),
                ),
                ("minecraft:blue_wool", part(2.0, "block.x.", false)),
                (
                    "minecraft:snow",
                    Answer {
                        at_y: Some(64),
                        ..part(2.0, "mymod:block.x.", false)
                    },
                ),
            ] {
                let key = r.block_key(block);
                r.block_part(key, answer);
            }
            let torch = r.block_key("minecraft:torch");
            r.block_part(torch, TorchOnStone);
            let yellow_wool = r.block_key("minecraft:yellow_wool");
            r.block_part(yellow_wool, Layered);
        }
    }
    let mods: crate::Mods = vec![ModEntry::new("sound_type_test", Box::new(SoundTypeMod))].into();
    crate::__private::install(mods.clone());
    install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false).unwrap();
    mark_game_thread();
}
