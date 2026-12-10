//! A dedicated server's mods taking vanilla roots over (`replace_vanilla_commands`), the ban lists
//! they write (`ban_player`, `ban_ip`...) and the ban screen they answer (`player_login_refused`),
//! against real LAN guests.

use super::native_guest_turn_tests::with_guests;
use horizon_client::text::Text;
use horizon_server_files::duration::now_millis;
use horizon_server_files::user_lists::{BanList, IpBanList, NameAndId, OpList, WhiteList};
use mod_api::{BanRefusal, Flow, Hooks, LoginBan, ModEntry, ServerHost};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Ran = Arc<Mutex<Vec<&'static str>>>;

/// Registers `kick <target:player>`, claims vanilla's `kick`, and runs it by noting its id.
struct Kicker {
    id: &'static str,
    ran: Ran,
}

#[mod_api::__subscriptions]
impl Hooks for Kicker {
    fn register_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::op("kick <target:player>", 3));
    }
    fn replace_vanilla_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::ReplaceVanillaCommandsEvent<'_>,
    ) {
        event.roots.push("kick".to_owned());
    }
    fn run_mod_command(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        if event.command.literals.first().map(String::as_str) != Some("kick") {
            return Flow::Continue;
        }
        self.ran.lock().unwrap().push(self.id);
        Flow::Cancel
    }
}

fn kickers(ids: &[&'static str], ran: &Ran) -> mod_api::Mods {
    ids.iter()
        .map(|&id| {
            ModEntry::new(
                id,
                Box::new(Kicker {
                    id,
                    ran: ran.clone(),
                }),
            )
        })
        .collect::<Vec<_>>()
        .into()
}

fn rebuild(game: &mut super::Game<'_>) {
    game.build_native_commands(&game.level.enabled_features.clone());
}

fn pending(game: &super::Game<'_>, conn: u32) -> bool {
    game.lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .disconnect_pending
}

#[test]
#[ignore = "daily"]
fn a_dedicated_servers_mod_takes_over_a_vanilla_root() {
    let ran = Ran::default();
    mod_platform::testing::with_mods(kickers(&["punish"], &ran), || {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            rebuild(game);
            assert_eq!(game.native_commands.taken("kick"), Some("punish"));
            assert!(game.native_commands.conflicts().is_empty());
            assert_eq!(game.native_commands.level("kick"), Some(3));
            // `run_command` (the console's path too) and a player's command reach the mod, and
            // vanilla's kick never runs.
            assert!(game.native_run_command("kick guest13"));
            assert_eq!(
                game.as_guest(12, |g| g.perform_native_command(12, 3, "kick guest13")),
                Some(true)
            );
            assert_eq!(*ran.lock().unwrap(), ["punish", "punish"]);
            assert!(!pending(game, 13));
            // A LAN host keeps vanilla's: the mod isn't asked, and vanilla's kick runs.
            game.options.dedicated = None;
            rebuild(game);
            assert_eq!(game.native_commands.taken("kick"), None);
            assert!(game.native_run_command("kick guest13"));
            assert_eq!(ran.lock().unwrap().len(), 2);
            assert!(pending(game, 13));
        });
    });
}

#[test]
#[ignore = "daily"]
fn two_claims_need_an_override_and_only_its_mod_runs() {
    let ran = Ran::default();
    mod_platform::testing::with_mods(kickers(&["first", "second"], &ran), || {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            rebuild(game);
            // No `command-override.kick`: neither gets it, and the server would refuse to start.
            assert_eq!(game.native_commands.taken("kick"), None);
            let conflicts = game.native_commands.conflicts();
            assert_eq!(conflicts.len(), 1);
            assert!(
                conflicts[0].contains("first and second") && conflicts[0].contains("/kick"),
                "{conflicts:?}"
            );
            game.native_commands.overrides =
                HashMap::from([("kick".to_owned(), "second".to_owned())]);
            rebuild(game);
            assert_eq!(game.native_commands.taken("kick"), Some("second"));
            assert!(game.native_commands.conflicts().is_empty());
            // `first` is asked first and would take it: only `second` hears it.
            assert!(game.native_run_command("kick guest13"));
            assert_eq!(*ran.lock().unwrap(), ["second"]);
        });
    });
}

fn lists(dir: &std::path::Path) -> Arc<Mutex<crate::game::dedicated::Lists>> {
    Arc::new(Mutex::new(crate::game::dedicated::Lists {
        ops: OpList::new(dir.join("ops.json")),
        white: WhiteList::new(dir.join("whitelist.json")),
        bans: BanList::new(dir.join("banned-players.json")),
        ip_bans: IpBanList::new(dir.join("banned-ips.json")),
        use_whitelist: false,
        enforce_whitelist: false,
        op_level: 4,
        player_idle_timeout: 0,
        stop: false,
        autosave: true,
        whitelist_bypass: Vec::new(),
    }))
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[ignore = "daily"]
fn a_mod_bans_and_unbans_players_and_addresses_in_vanillas_files() {
    with_guests(|game| {
        assert_eq!(
            game.ban_player(12, "guest12", None, "Mod", None),
            Err(BanRefusal::NotDedicated)
        );
        let dir = scratch("mod-ban-lists");
        let lists = lists(&dir);
        game.server_lists = Some(lists.clone());
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| g.address = "192.0.2.13:25565".parse().unwrap())
            .unwrap();

        // An offline player, for good, and an online one, who is kicked.
        let offline = game
            .ban_player(99, "Gone", Some("alts"), "Staff", None)
            .unwrap();
        assert_eq!((offline.source.as_str(), offline.expires), ("Staff", None));
        // A whole second, as the file keeps it (a mod's ban end is rounded up to one).
        let until = (now_millis() / 1000 + 3_600) * 1000;
        game.ban_player(12, "guest12", None, "", Some(until))
            .unwrap();
        assert!(pending(game, 12));
        assert_eq!(
            game.ban_player(12, "guest12", None, "", None),
            Err(BanRefusal::AlreadyBanned)
        );
        assert_eq!(
            game.ban_player(50, "Late", None, "", Some(now_millis() - 1)),
            Err(BanRefusal::Expired)
        );
        let entry = game.ban_entry(12).unwrap();
        assert_eq!((entry.expires, entry.reason), (Some(until), None));
        let mut banned: Vec<u128> = game.bans().iter().map(|ban| ban.uuid).collect();
        banned.sort_unstable();
        assert_eq!(banned, [12, 99]);
        // The file is vanilla's.
        let file = std::fs::read_to_string(dir.join("banned-players.json")).unwrap();
        assert!(file.contains("\"reason\": \"alts\"") && file.contains("\"expires\": \"forever\""));

        // An address: the player on it is kicked and named; another spelling finds the entry.
        assert_eq!(
            game.ban_ip("not an address", None, "", None),
            Err(BanRefusal::InvalidAddress)
        );
        assert_eq!(
            game.ban_ip("192.0.2.13", Some("vpn"), "", None),
            Ok(vec![13])
        );
        assert!(pending(game, 13));
        assert_eq!(
            game.ip_ban_entry("::ffff:192.0.2.13").map(|ban| ban.reason),
            Some(Some("vpn".to_owned()))
        );
        assert_eq!(game.ip_bans().len(), 1);

        assert!(game.unban_player(12));
        assert!(!game.unban_player(12));
        assert!(game.unban_ip("192.0.2.13"));
        assert!(game.ip_bans().is_empty());
        let user = NameAndId {
            id: 99,
            name: "Gone".into(),
        };
        assert!(lists.lock().unwrap().bans.contains(&user));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// Answers a player ban's refusal with its own screen; leaves an address ban's to vanilla.
struct BanScreen;

#[mod_api::__subscriptions]
impl Hooks for BanScreen {
    fn player_login_refused(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoginRefusedEvent<'_>,
    ) -> Option<mod_api::Text> {
        match event.ban {
            LoginBan::Player(ban) => Some(mod_api::Text::literal(format!(
                "{} is banned by {}: {}",
                event.name,
                ban.source,
                ban.reason.as_deref().unwrap_or("-")
            ))),
            _ => None,
        }
    }
}

#[test]
#[ignore = "daily"]
fn a_mod_writes_the_ban_screen_of_a_refused_login() {
    use crate::game::dedicated::ban_screen::{BAN_SCREEN, Ban};
    use horizon_server_files::user_lists::BanEntry;
    let mods: mod_api::Mods = vec![ModEntry::new("screen", Box::new(BanScreen))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            // The first answer tells the gate a mod listens.
            game.answer_ban_screens();
            let steve = NameAndId {
                id: 7,
                name: "Steve".into(),
            };
            let vanilla = horizon_core::nbt::Tag::String("vanilla".into());
            let refused = std::thread::spawn({
                let (steve, vanilla) = (steve.clone(), vanilla.clone());
                move || {
                    let ip = "203.0.113.9".parse().unwrap();
                    let player = Ban::Player(BanEntry::new(
                        steve.clone(),
                        Some("Op".into()),
                        None,
                        Some("griefing".into()),
                    ));
                    let address = Ban::Ip(BanEntry::new(
                        "203.0.113.9".to_owned(),
                        Some("Op".into()),
                        None,
                        None,
                    ));
                    [player, address].map(|ban| {
                        BAN_SCREEN.text(
                            &steve,
                            ip,
                            ban,
                            vanilla.clone(),
                            std::time::Duration::from_secs(5),
                        )
                    })
                }
            });
            while !refused.is_finished() {
                game.answer_ban_screens();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let [player, address] = refused.join().unwrap();
            let mine = horizon_client::lan::data::component_nbt(
                &Text::literal("Steve is banned by Op: griefing").component(),
            );
            assert_eq!(player, mine);
            assert_eq!(address, vanilla);
            BAN_SCREEN.set_listened(false);
        });
    });
}

fn granted() -> mod_api::PermissionNode {
    mod_api::PermissionNode::new("claim.granted", mod_api::PermissionValueType::Boolean)
}

/// A mod that claims vanilla's `claim` root, registers `plain` usages (usage, level) and `gated`
/// usages behind `claim.granted` (granted to everyone), and notes its id when one of its usages of
/// `claim` runs. Only the mod with `gathers` gathers the node.
struct Claimer {
    id: &'static str,
    claim: &'static str,
    plain: Vec<(&'static str, u8)>,
    gated: Vec<&'static str>,
    gathers: bool,
    ran: Ran,
}

#[mod_api::__subscriptions]
impl Hooks for Claimer {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        if self.gathers {
            event
                .nodes
                .add(
                    granted(),
                    mod_api::NodeDefault::Level(mod_api::PermissionLevel::All),
                )
                .unwrap();
        }
    }
    fn register_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        for &(usage, level) in &self.plain {
            event.commands.push(mod_api::Command::op(usage, level));
        }
    }
    fn register_node_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        for usage in &self.gated {
            event
                .commands
                .push(mod_api::Command::new(usage).with_node(&granted()));
        }
    }
    fn replace_vanilla_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::ReplaceVanillaCommandsEvent<'_>,
    ) {
        event.roots.push(self.claim.to_owned());
    }
    fn run_mod_command(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        if event.command.literals.first().map(String::as_str) != Some(self.claim.trim()) {
            return Flow::Continue;
        }
        self.ran.lock().unwrap().push(self.id);
        Flow::Cancel
    }
}

fn claimer(
    id: &'static str,
    claim: &'static str,
    plain: &[(&'static str, u8)],
    gated: &[&'static str],
    ran: &Ran,
) -> ModEntry {
    ModEntry::new(
        id,
        Box::new(Claimer {
            id,
            claim,
            plain: plain.to_vec(),
            gated: gated.to_vec(),
            gathers: !gated.is_empty(),
            ran: ran.clone(),
        }),
    )
}

/// `mods` on a dedicated server's guests 12 and 13, with the permission nodes gathered, the
/// `command-override` lines `overrides` and the mods' commands built.
fn with_claims(
    mods: Vec<ModEntry>,
    overrides: &[(&str, &str)],
    test: impl FnOnce(&mut super::Game<'_>),
) {
    mod_platform::testing::with_mods(mods.into(), || {
        with_guests(|game| {
            game.build_registries();
            game.options.dedicated = Some(Vec::new());
            game.gather_permission_nodes("");
            game.native_commands.overrides = overrides
                .iter()
                .map(|(root, id)| ((*root).to_owned(), (*id).to_owned()))
                .collect();
            rebuild(game);
            test(game);
        });
    });
}

/// A taken root keeps only its owner's usages, whichever hook registered them and however they are
/// spaced: the loser's spaced plain usage (level 2) and its gated one (no usage level) both go, so
/// the root's level is the winner's 3.
#[test]
#[ignore = "daily"]
fn a_taken_root_keeps_only_its_owners_usages_spaced_or_gated() {
    let ran = Ran::default();
    let mods = vec![
        claimer(
            "first",
            "kick",
            &[("  kick <target:player>", 2)],
            &["kick <target:player> hard"],
            &ran,
        ),
        claimer("second", "kick", &[("kick <target:player>", 3)], &[], &ran),
    ];
    with_claims(mods, &[("kick", "second")], |game| {
        assert_eq!(game.native_commands.taken("kick"), Some("second"));
        assert_eq!(game.native_commands.level("kick"), Some(3));
        assert!(game.native_run_command("kick guest13"));
        assert!(!game.native_run_command("kick guest13 hard"));
        assert_eq!(*ran.lock().unwrap(), ["second"]);
    });
}

/// A gated usage is its mod's too: the owner whose only usage of the root is gated keeps it.
#[test]
#[ignore = "daily"]
fn a_taken_root_whose_owner_only_gates_it_is_the_owners() {
    let ran = Ran::default();
    let mods = vec![claimer(
        "gate",
        "kick",
        &[],
        &["kick <target:player>"],
        &ran,
    )];
    with_claims(mods, &[], |game| {
        assert_eq!(game.native_commands.taken("kick"), Some("gate"));
        assert!(game.native_run_command("kick guest13"));
        assert_eq!(*ran.lock().unwrap(), ["gate"]);
        assert!(!pending(game, 13));
    });
}

/// A player's `/list` reaches the mod that took it over, from the guest packet path too.
#[test]
#[ignore = "daily"]
fn a_players_list_reaches_the_mod_that_took_it_over() {
    let ran = Ran::default();
    let mods = vec![claimer("roster", "list", &[("list", 0)], &[], &ran)];
    with_claims(mods, &[], |game| {
        assert_eq!(game.native_commands.taken("list"), Some("roster"));
        game.guest_command(12, "list", None);
        game.run_guest_commands();
        assert_eq!(*ran.lock().unwrap(), ["roster"]);
    });
}

/// A claim with no accepted usage keeps vanilla's command, the console's included, and so does a
/// lone claim whose `command-override` names another mod; neither stops the server.
#[test]
#[ignore = "daily"]
fn a_claim_with_no_usage_or_overridden_away_keeps_vanillas_command() {
    let ran = Ran::default();
    let mods = vec![claimer("empty", "kick", &[], &[], &ran)];
    with_claims(mods, &[], |game| {
        assert_eq!(game.native_commands.taken("kick"), None);
        assert!(game.native_commands.conflicts().is_empty());
        assert!(game.native_run_command("kick guest13"));
        assert!(pending(game, 13), "vanilla's kick ran");
    });
    let mods = vec![claimer(
        "solo",
        "kick",
        &[("kick <target:player>", 3)],
        &[],
        &ran,
    )];
    with_claims(mods, &[("kick", "other")], |game| {
        assert_eq!(game.native_commands.taken("kick"), None);
        assert!(game.native_commands.conflicts().is_empty());
        assert!(game.native_run_command("kick guest13"));
        assert!(pending(game, 13), "vanilla's kick ran");
        assert!(ran.lock().unwrap().is_empty());
    });
}

/// A taken root's vanilla alias goes with it: `tp` neither runs nor completes once a mod has
/// `teleport` (the sent tree is `lan::commands`' test).
#[test]
#[ignore = "daily"]
fn a_taken_roots_alias_goes_with_it() {
    let ran = Ran::default();
    let mods = vec![claimer(
        "porter",
        "teleport",
        &[("teleport <target:player>", 2)],
        &[],
        &ran,
    )];
    with_claims(mods, &[], |game| {
        assert_eq!(game.native_commands.taken("teleport"), Some("porter"));
        assert!(!game.native_run_command("tp guest13"));
        assert!(game.native_run_command("teleport guest13"));
        assert_eq!(*ran.lock().unwrap(), ["porter"]);
        assert!(game.ui.dispatcher.0.find("tp").is_none());
    });
}

/// Addresses are found, added, removed and kicked by their canonical form: an entry spelled out
/// in full is the compressed spelling's, and a client on an IPv4-mapped address is that IPv4's.
#[test]
#[ignore = "daily"]
fn a_mods_address_bans_go_by_the_canonical_address() {
    with_guests(|game| {
        let dir = scratch("mod-ban-canonical");
        let lists = lists(&dir);
        lists
            .lock()
            .unwrap()
            .ip_bans
            .add(horizon_server_files::user_lists::BanEntry::new(
                "2001:0db8:0000:0000:0000:0000:0000:0001".to_owned(),
                None,
                None,
                None,
            ));
        game.server_lists = Some(lists.clone());
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                g.address = "[::ffff:192.0.2.13]:25565".parse().unwrap()
            })
            .unwrap();
        assert_eq!(
            game.ban_ip("2001:db8::1", None, "", None),
            Err(BanRefusal::AlreadyBanned)
        );
        assert!(game.unban_ip("2001:db8::1"));
        assert!(game.ip_bans().is_empty());
        assert_eq!(
            game.ban_ip("::ffff:192.0.2.13", None, "", None),
            Ok(vec![13])
        );
        assert!(pending(game, 13));
        let kept: Vec<String> = game.ip_bans().into_iter().map(|ban| ban.address).collect();
        assert_eq!(kept, ["192.0.2.13"]);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A mod's ban ends on a whole second, rounded up, as the list file keeps it (M1's
/// `player_ban_until` rule).
#[test]
#[ignore = "daily"]
fn a_mods_ban_ends_on_a_whole_second() {
    with_guests(|game| {
        let dir = scratch("mod-ban-second");
        game.server_lists = Some(lists(&dir));
        let until = (now_millis() / 1000 + 3600) * 1000 + 1;
        let ban = game.ban_player(99, "Gone", None, "", Some(until)).unwrap();
        assert_eq!(ban.expires, Some(until - 1 + 1000));
        game.ban_ip("192.0.2.40", None, "", Some(until)).unwrap();
        let ip = game.ip_ban_entry("192.0.2.40").unwrap();
        assert_eq!(ip.expires, Some(until - 1 + 1000));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A ban to the end of time is refused as `ban_until` refuses one past `MAX_DURATION`, with no
/// overflow on the way and nothing written.
#[test]
#[ignore = "daily"]
fn a_mods_ban_past_the_longest_is_refused() {
    with_guests(|game| {
        let dir = scratch("mod-ban-far");
        game.server_lists = Some(lists(&dir));
        assert_eq!(
            game.ban_player(99, "Gone", None, "", Some(i64::MAX)),
            Err(BanRefusal::TooLong)
        );
        assert_eq!(
            game.ban_ip("192.0.2.41", None, "", Some(i64::MAX)),
            Err(BanRefusal::TooLong)
        );
        assert!(game.bans().is_empty() && game.ip_bans().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// Every spelling of an address is asked, ended ones dropped: an ended entry in one spelling
/// doesn't hide a ban for good in another, which a mod's shorter ban then can't replace; login and
/// lookup find the ban for good too (the login check: `an_ended_spelling_of_an_address_still_refuses_its_login`).
#[test]
#[ignore = "daily"]
fn an_ended_spelling_of_an_address_does_not_hide_its_ban_for_good() {
    use horizon_server_files::user_lists::BanEntry;
    // Both orders of the two spellings in the list's own iteration.
    for (ended, forever) in [
        ("::ffff:203.0.113.7", "203.0.113.7"),
        ("0:0:0:0:0:0:0:1", "::1"),
    ] {
        with_guests(|game| {
            let dir = scratch("mod-ban-spellings");
            let lists = lists(&dir);
            {
                let mut lists = lists.lock().unwrap();
                lists.ip_bans.add(BanEntry::new(
                    ended.to_owned(),
                    None,
                    Some(now_millis() - 60_000),
                    None,
                ));
                lists
                    .ip_bans
                    .add(BanEntry::new(forever.to_owned(), None, None, None));
            }
            game.server_lists = Some(lists.clone());
            let until = (now_millis() / 1000 + 3_600) * 1000;
            assert_eq!(
                game.ban_ip(forever, None, "", Some(until)),
                Err(BanRefusal::AlreadyBanned),
                "{ended} / {forever}"
            );
            assert_eq!(game.ip_ban_entry(ended).map(|ban| ban.expires), Some(None));
            std::fs::remove_dir_all(dir).unwrap();
        });
    }
}

/// One unban takes every spelling of an address away: with two live bans in two spellings, the
/// lookup a login makes finds neither afterwards.
#[test]
#[ignore = "daily"]
fn one_unban_takes_every_spelling_of_an_address_away() {
    use horizon_server_files::user_lists::BanEntry;
    with_guests(|game| {
        let dir = scratch("mod-unban-spellings");
        let lists = lists(&dir);
        {
            let mut lists = lists.lock().unwrap();
            lists.ip_bans.add(BanEntry::new(
                "::ffff:203.0.113.7".to_owned(),
                None,
                Some(now_millis() + 3_600_000),
                None,
            ));
            lists
                .ip_bans
                .add(BanEntry::new("203.0.113.7".to_owned(), None, None, None));
        }
        game.server_lists = Some(lists.clone());
        assert!(game.unban_ip("203.0.113.7"));
        assert_eq!(game.ip_bans().len(), 0, "both spellings are gone");
        let eve = NameAndId {
            id: 5,
            name: "Eve".into(),
        };
        for address in ["203.0.113.7", "::ffff:203.0.113.7"] {
            assert!(game.ip_ban_entry(address).is_none(), "{address} logs in");
            let at = std::net::SocketAddr::new(address.parse().unwrap(), 25565);
            let refusal = lists.lock().unwrap().can_login(at, &eve);
            assert!(refusal.is_none(), "{address} logs in");
        }
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A ban the list file can't keep is refused with `NotSaved`: nothing is listed and nobody is
/// kicked, so a mod never takes a ban that a restart would lose for one that holds.
#[test]
#[ignore = "daily"]
fn a_ban_the_list_cannot_save_is_refused_and_kept_nowhere() {
    with_guests(|game| {
        let dir = scratch("mod-ban-unsaved");
        // The lists' folder is a file, so neither list can be written.
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, b"").unwrap();
        let lists = lists(&blocked);
        game.server_lists = Some(lists.clone());
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| g.address = "192.0.2.13:25565".parse().unwrap())
            .unwrap();
        assert_eq!(
            game.ban_player(12, "guest12", None, "", None),
            Err(BanRefusal::NotSaved)
        );
        assert!(lists.lock().unwrap().bans.entries().is_empty());
        assert!(!pending(game, 12));
        assert_eq!(
            game.ban_ip("192.0.2.13", None, "", None),
            Err(BanRefusal::NotSaved)
        );
        assert!(game.ip_bans().is_empty());
        assert!(!pending(game, 13));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A player ban that has ended is no ban: `unban_player` drops it and answers false, as the
/// login and `ban_player` already treat it.
#[test]
#[ignore = "daily"]
fn unbanning_a_player_whose_ban_ended_answers_false() {
    use horizon_server_files::user_lists::BanEntry;
    with_guests(|game| {
        let dir = scratch("mod-unban-ended");
        let lists = lists(&dir);
        let eve = NameAndId {
            id: 5,
            name: "Eve".into(),
        };
        lists
            .lock()
            .unwrap()
            .bans
            .add(BanEntry::new(eve, None, Some(now_millis() - 60_000), None));
        game.server_lists = Some(lists.clone());
        assert!(!game.unban_player(5));
        assert!(lists.lock().unwrap().bans.entries().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// An address ban that has ended is no ban either: `unban_ip` drops it and answers false, as
/// `unban_player` does for a player.
#[test]
#[ignore = "daily"]
fn unbanning_an_address_whose_ban_ended_answers_false() {
    use horizon_server_files::user_lists::BanEntry;
    with_guests(|game| {
        let dir = scratch("mod-unban-ip-ended");
        let lists = lists(&dir);
        lists.lock().unwrap().ip_bans.add(BanEntry::new(
            "192.0.2.7".to_owned(),
            None,
            Some(now_millis() - 60_000),
            None,
        ));
        game.server_lists = Some(lists.clone());
        assert!(!game.unban_ip("192.0.2.7"));
        assert!(lists.lock().unwrap().ip_bans.entries().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A usage keeps the parser's literal: a mod's `/list` (typed `//list`) is a root of its own, so
/// another mod's takeover of vanilla `list` leaves it.
#[test]
#[ignore = "daily"]
fn a_mods_slash_root_survives_a_takeover_of_the_plain_root() {
    struct Slash(Ran);
    #[mod_api::__subscriptions]
    impl Hooks for Slash {
        fn register_commands(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.push(mod_api::Command::op("/list", 0));
        }
        fn run_mod_command(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> Flow {
            if event.command.literals.first().map(String::as_str) != Some("/list") {
                return Flow::Continue;
            }
            self.0.lock().unwrap().push("slash");
            Flow::Cancel
        }
    }
    let ran = Ran::default();
    let mods = vec![
        ModEntry::new("slash", Box::new(Slash(ran.clone()))),
        claimer("taker", "list", &[("list", 0)], &[], &ran),
    ];
    with_claims(mods, &[], |game| {
        assert_eq!(game.native_commands.taken("list"), Some("taker"));
        assert!(game.native_run_command("/list"));
        assert!(game.native_run_command("list"));
        assert_eq!(*ran.lock().unwrap(), ["slash", "taker"]);
    });
}
