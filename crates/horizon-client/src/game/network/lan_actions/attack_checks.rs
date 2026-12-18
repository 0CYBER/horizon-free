//! `ServerGamePacketListenerImpl.handleAttack`'s checks between the target's lookup and
//! `Player.attack`: the world border, the attack range, and the targets no player may attack.
use super::*;
use horizon_protocol::text::translatable;

impl Game<'_> {
    /// Whether a guest's attack on entity `id` ends before `Player.attack` (handleAttack).
    /// The guest who attacks an `ItemEntity`, an `ExperienceOrb`, themselves or an
    /// `AbstractArrow` that is not `isAttackable` is disconnected with
    /// `multiplayer.disconnect.invalid_entity_attacked`.
    pub(super) fn guest_attack_stops(&mut self, gi: usize, id: i32) -> bool {
        use crate::game::commands::Target;
        let Some(host) = self.lan.as_ref() else {
            return true;
        };
        let guest = &host.hub.guests[gi];
        let present = host.hub.here(guest)
            || (guest.is_fake() && guest.placed && guest.dimension == host.hub.config.dimension);
        if !present || !guest.left_reason.is_empty() {
            return true;
        }
        let conn = guest.conn;
        let target = if guest.entity_id == id {
            Some(guest.bounds())
        } else {
            self.level_entity(id).and_then(|target| {
                let refused = match target {
                    Target::Item(_) | Target::Orb(_) => true,
                    Target::Projectile(_) | Target::Trident(_) => {
                        let kind = self.target_type(target);
                        if !matches!(
                            kind.as_str(),
                            "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident"
                        ) {
                            return None;
                        }
                        // `AbstractArrow.isAttackable` over the sent
                        // `#minecraft:redirectable_projectile`, through the
                        // shared helper; tag data the host never sent (or a
                        // type its registry does not know) never kicks.
                        self.guest_arrow_refused(&kind)
                    }
                    _ => false,
                };
                refused
                    .then(|| self.selector_target_bounds(target))
                    .flatten()
            })
        };
        let Some(target) = target else {
            return false;
        };
        if !guest.client_loaded()
            || !self.inside_border(&target)
            || self.as_guest_at(gi, conn, |g| {
                g.within_attack_range(&target) && !g.holds_piercing_weapon()
            }) != Ok(true)
        {
            return true;
        }
        let host = self.lan.as_mut().unwrap();
        let name = host.hub.guests[gi].name.clone();
        host.hub.kick(
            conn,
            translatable("multiplayer.disconnect.invalid_entity_attacked", &[]),
        );
        log::warn!("Player {name} tried to attack an invalid entity");
        true
    }

    /// `Entity.isAttackable` as `Player.cannotAttack` checks it: items, experience orbs, falling
    /// blocks, firework rockets, eyes of ender, and arrows/tridents outside
    /// `#minecraft:redirectable_projectile` are not attackable.
    pub(in crate::game) fn entity_is_attackable(
        &self,
        target: crate::game::commands::Target,
    ) -> bool {
        use crate::game::commands::Target;
        match target {
            Target::Item(_) | Target::Orb(_) | Target::Falling(_) | Target::Rocket(_) => false,
            Target::Projectile(_) | Target::Trident(_) | Target::Other(_) => {
                let kind = self.target_type(target);
                if kind == "minecraft:eye_of_ender" {
                    return false;
                }
                if matches!(
                    kind.as_str(),
                    "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident"
                ) {
                    return self.is_redirectable_type(&kind);
                }
                true
            }
            _ => true,
        }
    }

    /// The main-hand stack has `minecraft:piercing_weapon`: its item
    /// defaults merged with the stack's patch, a removal honored.
    pub(in crate::game) fn holds_piercing_weapon(&self) -> bool {
        self.held().is_some_and(|stack| {
            self.pack
                .item_renderer
                .models
                .components_view(&horizon_client::item_render::stack_view_shared(stack))
                .contains_key("minecraft:piercing_weapon")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_client::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_core::position::ChunkPos;
    use horizon_protocol::packets::configuration::{
        ClientInformation, RegistryTags, TagEntry, UpdateTags,
    };
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    fn tags(redirectable: &[i32]) -> UpdateTags {
        UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:entity_type".into(),
                tags: vec![TagEntry {
                    name: "minecraft:redirectable_projectile".into(),
                    ids: redirectable.to_vec(),
                }],
            }],
        }
    }

    /// `AbstractArrow.isAttackable` reads the tag the players were sent: a data pack that
    /// puts arrows in `#minecraft:redirectable_projectile` makes them attackable, and a
    /// vanilla client then picks and attacks them, which must not kick. Only
    /// `Some(false)` — the tag was sent and the type is not in it — kicks; an
    /// unknown type or an unsent tag answers `None`.
    #[test]
    fn an_arrow_is_attackable_only_in_the_sent_redirectable_tag() {
        use crate::game::deflect::redirectable_in_sent;
        assert_eq!(redirectable_in_sent(&tags(&[30, 40]), Some(5)), Some(false));
        assert_eq!(redirectable_in_sent(&tags(&[5, 30, 40]), Some(5)), Some(true));
        assert_eq!(redirectable_in_sent(&tags(&[30]), None), None, "an unknown type");
        assert_eq!(
            redirectable_in_sent(&UpdateTags { registries: vec![] }, Some(5)),
            None,
            "no entity type tags"
        );
    }

    fn disconnects(rx: &mpsc::Receiver<Out>) -> Vec<horizon_core::nbt::Tag> {
        rx.try_iter()
            .filter_map(|out| match out {
                Out::Disconnect(reason) => Some(reason),
                _ => None,
            })
            .collect()
    }

    /// handleAttack disconnects a player who attacks a dropped item, an experience orb,
    /// themselves, an arrow or a thrown trident (`invalid_entity_attacked`); a pig is
    /// attacked as before, and an item out of reach, or attacked with a spear in hand,
    /// ends the attack without a kick — and with a spear in hand a raw Attack packet
    /// on the pig lands nothing either.
    #[test]
    #[ignore = "daily"]
    fn attacking_an_item_an_orb_oneself_or_an_arrow_kicks_the_player() {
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
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("horizon-attack-checks-unit-{}", std::process::id())),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap()
            .0;
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone);
            }
        }
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "attack-checks-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let summoned = |game: &mut Game<'_>, command: &str| {
            let before = game.next_entity;
            assert!(game.run_command(command), "{command}");
            game.lan_assign_ids();
            assert!(game.next_entity > before, "{command}");
            game.next_entity as i32
        };
        let pig = summoned(
            &mut game,
            "summon pig 6.5 200 4.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
        );
        let item = summoned(
            &mut game,
            "summon item 4.5 200 6 {NoGravity:1b,Item:{id:\"minecraft:stone\",count:1}}",
        );
        let far_item = summoned(
            &mut game,
            "summon item 4.5 200 12.5 {NoGravity:1b,Item:{id:\"minecraft:stone\",count:1}}",
        );
        let orb = summoned(
            &mut game,
            "summon experience_orb 3 200 4.5 {NoGravity:1b,Value:1s}",
        );
        let arrow = summoned(&mut game, "summon arrow 4.5 200.5 3 {NoGravity:1b}");
        let trident = summoned(&mut game, "summon trident 5.5 200.5 3 {NoGravity:1b}");
        let (tx, rx) = mpsc::channel();
        let fresh_guest = |conn, entity_id| {
            let mut guest = Guest::new(
                Joined {
                    conn,
                    uuid: 332,
                    name: "AttackGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx.clone(), Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                entity_id,
                [4.5, 200.0, 4.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            guest.load_timeout = 0;
            guest
        };
        game.next_entity += 1;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(fresh_guest(2, game.next_entity as i32));
        let attack = |game: &mut Game<'_>, conn, id: i32| {
            game.lan_guest_packet(conn, S::Attack(play::Attack { id }));
        };
        let kicked = vec![translatable(
            "multiplayer.disconnect.invalid_entity_attacked",
            &[],
        )];

        let hp = |g: &Game<'_>| g.mobs.iter().find(|m| m.id as i32 == pig).unwrap().health;
        let full = hp(&game);
        attack(&mut game, 2, pig);
        assert_eq!(disconnects(&rx), vec![], "a pig is a target");
        assert!(hp(&game) < full, "the pig is not hurt: {full} health left");
        let hurt = hp(&game);
        attack(&mut game, 2, far_item);
        assert_eq!(disconnects(&rx), vec![], "an item out of reach");
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[0] = Some(ItemStack::new("minecraft:iron_spear", 1));
            guest.selected = 0;
        });
        attack(&mut game, 2, item);
        assert_eq!(disconnects(&rx), vec![], "a spear in hand");
        // handleAttack ends before Player.attack for a piercing main hand:
        // a raw Attack packet on the pig lands nothing (a spear jabs only
        // through the Stab player action). Recharge the swing the first
        // hit spent first, so a blow that did land would hurt the pig —
        // without the skip this assertion fails.
        game.as_guest(2, |g| g.attack_ticks = 100).unwrap();
        attack(&mut game, 2, pig);
        assert_eq!(disconnects(&rx), vec![], "a spear against the pig");
        assert_eq!(
            hp(&game),
            hurt,
            "the pig is not hurt further through a piercing hand"
        );
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[0] = None;
        });
        game.lan.as_mut().unwrap().hub.guests.remove(0);
        for (case, (what, target)) in [
            ("an item", Some(item)),
            ("an experience orb", Some(orb)),
            ("themselves", None),
            ("an arrow", Some(arrow)),
            ("a thrown trident", Some(trident)),
        ]
        .into_iter()
        .enumerate()
        {
            // Each kick ends a connection. A later invalid target needs a new
            // guest, not another packet from the already disconnected player.
            game.next_entity += 1;
            let me = game.next_entity as i32;
            let conn = 3 + case as u32;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(fresh_guest(conn, me));
            attack(&mut game, conn, target.unwrap_or(me));
            assert_eq!(disconnects(&rx), kicked, "{what}");
            game.lan.as_mut().unwrap().hub.guests.remove(0);
        }
    }
}
