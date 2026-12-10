//! A server mod's ban (`native_player_moderation`), a mute's enforcement, and the text
//! `player_edit_book_text` hands a mod, against real LAN guests.

use super::native_guest_turn_tests::with_guests;
use horizon_client::items::ItemStack;
use horizon_protocol::packets::play::EditBook;
use horizon_server_files::duration::{MAX_DURATION, now_millis};
use horizon_server_files::mutes::MuteList;
use horizon_server_files::user_lists::{
    BanEntry, BanList, IpBanList, NameAndId, OpList, WhiteList,
};
use mod_api::{Flow, Hooks, ModEntry, PlayerEditBookTextEvent, ServerHost, prelude::*};
use std::sync::{Arc, Mutex};

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A dedicated server's lists, kept in `dir`.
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

#[test]
#[ignore = "daily"]
fn a_mute_refuses_chat_and_message_commands() {
    with_guests(|game| {
        let a = game.players().server_players()[0];
        let dir = scratch("mute");
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.mutes = Some(MuteList::new(dir.join("mutes.json")));
        let until = Some(now_millis() + 600_000);
        assert!(hub.mute(a.uuid(), "guest12", until, "Server", Some("spam".into())));
        assert!(hub.refuse_muted(0));
        assert!(!hub.refuse_muted(1));
        // A message command is refused with the chat; a command without a message is not.
        assert!(!game.command_allowed_if_muted(0, "msg guest13 hi"));
        assert!(game.command_allowed_if_muted(0, "list"));
        assert!(game.command_allowed_if_muted(1, "msg guest12 hi"));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_ban_lasts_until_its_time_and_kicks_the_player() {
    with_guests(|game| {
        let a = game.players().server_players()[0];
        let until = (now_millis() / 1000 + 3_600) * 1000;
        // No ban list: not a dedicated server.
        assert!(!a.ban_until(game, until, "slurs"));
        let dir = scratch("mod-ban");
        let lists = lists(&dir);
        game.server_lists = Some(lists.clone());

        assert!(a.ban_until(game, until, "slurs"));
        let user = NameAndId {
            id: a.uuid(),
            name: "guest12".into(),
        };
        let ban = lists.lock().unwrap().bans.get(&user).cloned().unwrap();
        assert_eq!(ban.expires, Some(until));
        assert_eq!(ban.reason.as_deref(), Some("slurs"));
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert!(guest.disconnect_pending);
        assert!(
            !game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .disconnect_pending
        );
        // The first ban stands.
        assert!(!a.ban_until(game, until + 3_600_000, "again"));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// A mod ban ends on a whole second, as `banned-players.json` keeps it, rounded up so it never
/// ends before the time asked, also after a restart. A time not in the future and one past the
/// cap (`MAX_DURATION` ahead) are refused, the cap itself is not, and a permanent ban stands.
#[test]
#[ignore = "daily"]
fn a_mod_ban_ends_on_a_whole_second_rounded_up_within_the_cap() {
    with_guests(|game| {
        let players = game.players().server_players();
        let (a, b) = (players[0], players[1]);
        let dir = scratch("mod-ban-second");
        let lists = lists(&dir);
        game.server_lists = Some(lists.clone());
        let user = NameAndId {
            id: a.uuid(),
            name: "guest12".into(),
        };
        let until = (now_millis() / 1000 + 3_600) * 1000 + 1;
        assert!(a.ban_until(game, until, "slurs"));
        let end = lists
            .lock()
            .unwrap()
            .bans
            .get(&user)
            .and_then(|ban| ban.expires);
        assert_eq!(end, Some(until - 1 + 1000), "a fractional second rounds up");
        let mut after = BanList::new(dir.join("banned-players.json"));
        after.load().unwrap();
        assert_eq!(
            after.get(&user).and_then(|ban| ban.expires),
            end,
            "after a restart"
        );

        assert!(!b.ban_until(game, now_millis() - 1_000, "past"));
        assert!(!b.ban_until(game, now_millis() + MAX_DURATION + 60_000, "too far"));
        assert!(b.ban_until(game, now_millis() + MAX_DURATION - 60_000, "far"));

        {
            let mut lists = lists.lock().unwrap();
            assert!(lists.bans.remove(&user));
            lists
                .bans
                .add(BanEntry::new(user.clone(), Some("Op".into()), None, None));
        }
        assert!(!a.ban_until(game, until, "again"));
        let kept = lists.lock().unwrap().bans.get(&user).map(|ban| ban.expires);
        assert_eq!(kept, Some(None), "the permanent ban stands");
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// An old-SDK mod's `text_allowed` still refuses a word of the server's list with no filter mod
/// loaded: Horizon's word list (`[chat_filter]`) stays behind it.
#[test]
#[ignore = "daily"]
fn text_allowed_refuses_a_listed_word_without_a_filter_mod() {
    with_guests(|game| {
        let dir = scratch("text-allowed");
        std::fs::write(dir.join("words.txt"), "grimword\n").unwrap();
        let loaded = horizon_chat_filter::load(
            "[chat_filter]\nwords_file = \"words.txt\"\nlog = \"\"\n",
            &dir,
        );
        game.lan.as_mut().unwrap().hub.chat_filter = loaded.guard;
        assert_eq!(game.messages().text_allowed("a grimword here"), Some(false));
        assert_eq!(game.messages().text_allowed("hello there"), Some(true));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// What the mute mod heard run.
struct Muter(Arc<Mutex<Vec<String>>>);

#[mod_api::__subscriptions]
impl Hooks for Muter {
    fn register_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::op("mute <who:word>", 3));
    }

    fn run_mod_command(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push(event.command.literals.join(" "));
        Flow::Cancel
    }
}

/// A mod that registers `mute` takes it from Horizon's built-in one: an operator's `/mute` runs
/// the mod's command, and the built-in mute list stays empty.
#[test]
#[ignore = "daily"]
fn a_mods_mute_command_replaces_the_built_in_one() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new("muter", Box::new(Muter(heard.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.build_registries();
            game.register_native_commands();
            let dir = scratch("mod-mute");
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.mutes = Some(MuteList::new(dir.join("mutes.json")));
            let i = hub.guests.iter().position(|g| g.conn == 12).unwrap();
            hub.guests.update(i, |g| g.permission = 4);
            game.guest_command(12, "mute guest13", None);
            game.run_guest_commands();
            let hub = &game.lan.as_ref().unwrap().hub;
            let muted = hub.guests.iter().position(|g| g.conn == 13).unwrap();
            assert!(!hub.is_guest_muted(muted), "the built-in /mute did not run");
            assert_eq!(*heard.lock().unwrap(), ["mute"]);
            std::fs::remove_dir_all(dir).unwrap();
        })
    });
}

type Heard = Arc<Mutex<Vec<(Vec<String>, Option<String>)>>>;

/// Keeps what it hears, and refuses a signing titled "no".
struct Reader(Heard);

#[mod_api::__subscriptions]
impl Hooks for Reader {
    fn player_edit_book_text(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerEditBookTextEvent<'_>,
    ) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push((event.page_texts.to_vec(), event.title.map(str::to_owned)));
        if event.title == Some("no") {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

#[test]
#[ignore = "daily"]
fn player_edit_book_text_hands_a_mod_the_pages_and_the_title() {
    let heard = Heard::default();
    let mods = vec![ModEntry::new(
        "book_reader",
        Box::new(Reader(heard.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_guests(|game| {
            game.as_guest(12, |game| {
                *game.stack_in_mut(0) = Some(ItemStack::new("minecraft:writable_book", 1));
            })
            .unwrap();
            let item = |game: &mut super::Game<'_>| {
                game.as_guest(12, |game| game.stack_in(0).unwrap().item.to_string())
                    .unwrap()
            };
            let pages = vec!["first".to_owned(), "second".to_owned()];
            let edit = |title: Option<&str>| EditBook {
                slot: 0,
                pages: pages.clone(),
                title: title.map(str::to_owned),
            };

            game.lan_edit_book(12, edit(Some("no")));
            assert_eq!(item(game), "minecraft:writable_book");
            game.lan_edit_book(12, edit(Some("Diary")));
            assert_eq!(item(game), "minecraft:written_book");
            assert_eq!(
                *heard.lock().unwrap(),
                [
                    (pages.clone(), Some("no".to_owned())),
                    (pages.clone(), Some("Diary".to_owned())),
                ]
            );
        });
    });
}
