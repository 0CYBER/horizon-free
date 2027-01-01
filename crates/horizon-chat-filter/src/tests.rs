// The test texts spell the slurs the filter must refuse: that is what they test.
use super::*;

fn filter() -> Filter {
    Filter::default_list()
}

#[test]
fn normalising_catches_the_usual_disguises() {
    let f = filter();
    for text in [
        "nigger",
        "NIGGER",
        "shut up nigga",
        "Niggers",
        "n1gg3r",
        "ni99a",
        "N!GGA",
        "nigg@",
        "n.i.g.g.e.r",
        "n_i_g_g_a",
        "n i g g e r",
        "n i gg a",
        "nig ger",
        "nig  gaaa",
        "niiiiggggggerrrrr",
        "ñíggér",
        "ｎｉｇｇｅｒ",
        "Niggeг",         // Cyrillic ghe for r
        "nіgger",         // Cyrillic i
        "nigg\u{0435}r",  // Cyrillic e
        "n\u{200B}igger", // a zero-width space
        "n\u{0301}igger", // a combining accent
        "𝐧𝐢𝐠𝐠𝐞𝐫",
        "ⓝⓘⓖⓖⓐ",
        "ɴɪɢɢᴀ",
        "hi nig",
        "f a g",
        "fag!",
        "you $pic",
        "FAGGOTINO-CHAN",
        "sandnigger",
        "lol kike",
    ] {
        assert!(f.matches(text), "{text:?} should be refused");
    }
}

#[test]
fn ordinary_words_pass() {
    let f = filter();
    for text in [
        "hello",
        "Niger",
        "I live in Niger",
        "Nigeria and the Niger river",
        "nigerian food",
        "proud2benigerian",
        "don't snigger",
        "sniggering at that",
        "a niggardly offer",
        "knight",
        "qKnights",
        "its still night",
        "anyone able to boot the latest nightly version?",
        "i hate nighbours",
        "can someune give mi night vision",
        "suspicious stew",
        "spicy food",
        "a raccoon in a cocoon",
        "Scunthorpe",
        "bigger trigger digger",
        "gg",
        "gg ez",
        "mini gg all",
        "kniga",
        "shenanigans",
        "dignity and signing",
        "Pakistan",
        "chinking glasses",
        "the trannys? no: transmission",
        "1nicerOli",
        "ask me evernig",
        "冰淇淋",
        "привет",
        "",
        "!!!",
    ] {
        assert!(!f.matches(text), "{text:?} should pass");
    }
}

#[test]
fn a_custom_list_has_the_same_syntax() {
    let f = Filter::new("# comment\n=bad\n~worse\nmeh\n!mehish*\n");
    assert!(f.matches("so bad"));
    assert!(!f.matches("badly"));
    assert!(f.matches("wor se"));
    assert!(f.matches("xxmehxx"));
    assert!(!f.matches("mehishness"));
    assert!(!f.matches("me h"));
}

#[test]
fn a_large_custom_list_keeps_rules_past_the_u16_boundary() {
    let list = "alpha\n".repeat(65_536) + "~omega\n";
    let filter = Filter::new(&list);
    assert_eq!(filter.len(), 65_537);
    assert!(filter.matches("alpha"));
    assert!(filter.matches("omega"));
    assert!(filter.matches("o me ga"));
    assert!(!filter.matches("hello"));
}

fn guard(config: Config) -> Guard {
    Guard::new(config, filter(), None)
}

const NOW: i64 = 1_793_469_939_000;
const MIN: i64 = 60_000;

#[test]
fn the_second_hit_mutes_and_the_third_bans() {
    let mut g = guard(Config::default());
    let id = 7;
    assert_eq!(g.strike(id, "Ann", NOW), (1, Action::Refused));
    assert_eq!(g.muted(id, NOW), None);
    let until = NOW + 3 * MIN + 10 * MIN;
    assert_eq!(
        g.strike(id, "Ann", NOW + 3 * MIN),
        (2, Action::Muted { until })
    );
    assert_eq!(g.muted(id, NOW + 4 * MIN).unwrap().until, Some(until));
    assert_eq!(g.muted(id, until), None);
    // The time spent muted doesn't count: 8 minutes after the mute ended is still within the window.
    assert_eq!(
        g.strike(id, "Ann", until + 8 * MIN),
        (
            3,
            Action::Banned {
                until: until + 8 * MIN + 24 * 60 * MIN
            }
        )
    );
    // Then it starts again.
    assert_eq!(g.strike(id, "Ann", until + 9 * MIN), (1, Action::Refused));
}

#[test]
fn hits_far_apart_dont_add_up() {
    let mut g = guard(Config::default());
    assert_eq!(g.strike(1, "Bo", NOW), (1, Action::Refused));
    assert_eq!(g.strike(1, "Bo", NOW + 11 * MIN), (1, Action::Refused));
    // Players are counted apart.
    assert_eq!(g.strike(2, "Cy", NOW + 12 * MIN), (1, Action::Refused));
}

#[test]
fn thresholds_are_configurable() {
    let mut g = guard(Config {
        mute_after: 0,
        tempban_after: 2,
        tempban_hours: 1,
        ..Config::default()
    });
    assert_eq!(g.strike(1, "Bo", NOW), (1, Action::Refused));
    assert_eq!(
        g.strike(1, "Bo", NOW + MIN),
        (
            2,
            Action::Banned {
                until: NOW + MIN + 60 * MIN
            }
        )
    );
    let mut off = guard(Config {
        mute_after: 0,
        tempban_after: 0,
        ..Config::default()
    });
    for k in 1..5 {
        assert_eq!(off.strike(1, "Bo", NOW + k), (k as u32, Action::Refused));
    }
}

#[test]
fn mutes_survive_a_restart_and_unmute_lifts_them() {
    let dir = std::env::temp_dir().join(format!("chat-filter-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let now = now_millis();
    let (mut g, problem) = Guard::load(Config::default(), &dir);
    assert_eq!(problem, None);
    g.strike(5, "Dee", now);
    let (_, action) = g.strike(5, "Dee", now);
    assert!(matches!(action, Action::Muted { .. }));
    let (mut again, _) = Guard::load(Config::default(), &dir);
    assert!(again.muted(5, now).is_some());
    assert_eq!(again.unmute("dee").as_deref(), Some("Dee"));
    assert_eq!(again.unmute("dee"), None);
    assert_eq!(again.muted(5, now), None);
    // An operator's mutes are kept too, with who and why.
    again.mute(6, "Eve", None, "Op", Some("spam".into()));
    again.mute(7, "Fay", Some(now + MIN), "Op", None);
    let (reloaded, _) = Guard::load(Config::default(), &dir);
    assert_eq!(reloaded.muted(5, now), None);
    let names: Vec<_> = reloaded
        .mutes(now)
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(names, ["Eve", "Fay"]);
    let eve = reloaded.muted(6, now).unwrap();
    assert_eq!(
        (eve.until, eve.by.as_deref(), eve.reason.as_deref()),
        (None, Some("Op"), Some("spam"))
    );
    assert_eq!(reloaded.mutes(now + MIN).len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_mute_file_from_before_manual_mutes_still_loads() {
    let saved: MutesFile = serde_json::from_str(
        r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000005","name":"Dee","until":5}]}"#,
    )
    .unwrap();
    assert_eq!(saved.mutes[0].until, Some(5));
    assert_eq!(saved.mutes[0].by, None);
}

#[test]
fn the_filter_never_shortens_an_operators_mute() {
    let mut g = guard(Config::default());
    g.mute(1, "Bo", None, "Op", None);
    g.strike(1, "Bo", NOW);
    g.strike(1, "Bo", NOW + MIN);
    assert_eq!(
        g.muted(1, NOW + 60 * MIN).unwrap().by.as_deref(),
        Some("Op")
    );
    // A shorter one is replaced by the filter's.
    g.mute(2, "Cy", Some(NOW + MIN), "Op", None);
    g.strike(2, "Cy", NOW);
    g.strike(2, "Cy", NOW);
    assert_eq!(g.muted(2, NOW).unwrap().until, Some(NOW + 10 * MIN));
}

#[test]
fn durations_print() {
    assert_eq!(duration_text(61_000), "2 minutes");
    assert_eq!(duration_text(MIN), "1 minute");
    assert_eq!(duration_text(2 * 60 * MIN), "2 hours");
    assert_eq!(duration_text(24 * 60 * MIN), "24 hours");
    assert_eq!(duration_text(3 * 24 * 60 * MIN), "3 days");
}

#[test]
fn a_missing_words_file_falls_back_to_the_built_in_list() {
    let config = Config {
        words_file: "nope.txt".into(),
        ..Config::default()
    };
    let (g, problem) = Guard::load(config, Path::new("/nonexistent-horizon"));
    assert!(problem.unwrap().contains("nope.txt"));
    assert!(g.filter.matches("nigger"));
}

#[test]
fn the_section_reads_from_server_toml() {
    let c = Config::from_server_toml("[server]\nport = 25565\n").unwrap();
    assert_eq!(c, Config::default());
    assert!(c.enabled);
    let c = Config::from_server_toml(
        "[chat_filter]\nenabled = true\nmute_after = 3\ntempban_after = 5\nwords_file = \"slurs.txt\"\n",
    )
    .unwrap();
    assert_eq!((c.mute_after, c.tempban_after), (3, 5));
    assert_eq!(c.words_file, "slurs.txt");
    assert!(
        !Config::from_server_toml("[chat_filter]\nenabled = false\n")
            .unwrap()
            .enabled
    );
    assert!(Config::from_server_toml("[chat_filter]\nmute = 2\n").is_err());
    assert!(Config::from_server_toml("[chat_filter]\nwindow_minutes = 0\n").is_err());
}

#[test]
fn log_lines_have_the_time_the_player_and_the_text() {
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(951_782_400_000), "2000-02-29T00:00:00Z");
    assert_eq!(
        log_line(NOW, "Ann", 1, "chat", 2, Action::Muted { until: 0 }, "a\nb"),
        "2026-10-31T18:05:39Z Ann 00000000-0000-0000-0000-000000000001 chat hit 2 muted: a b"
    );
}

#[test]
fn a_logged_text_or_name_cannot_forge_a_line() {
    let line = log_line(
        NOW,
        "Ann\r\nBob",
        1,
        "chat",
        1,
        Action::Refused,
        "a\rb\u{85}c\u{2028}d\u{2029}e\u{b}f\u{c}g",
    );
    assert!(!line.contains(|c: char| c.is_control() || c == '\u{2028}' || c == '\u{2029}'));
    assert!(line.contains(" Ann  Bob "));
    assert!(line.ends_with(": a b c d e f g"));
    // A long text is cut, with a marker.
    let long = log_line(NOW, "Ann", 1, "book", 1, Action::Refused, &"x".repeat(5000));
    assert!(long.len() < 1200 && long.ends_with("...[cut]"));
    // A chat line (256) is kept whole.
    let chat = "y".repeat(256);
    assert!(log_line(NOW, "Ann", 1, "chat", 1, Action::Refused, &chat).ends_with(&chat));
}

#[test]
fn a_message_costs_little() {
    // A long message through the whole list stays far below a tick (debug builds included).
    let f = filter();
    let text = "the quick brown fox jumps over the lazy dog ".repeat(6);
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        assert!(!f.matches(&text));
    }
    assert!(start.elapsed().as_millis() < 2000, "{:?}", start.elapsed());
}

#[test]
fn an_allow_line_without_letters_allows_nothing() {
    for line in ["!*", "!-*", "!", "!-"] {
        let f = Filter::new(&format!("nigger\n{line}\n"));
        assert!(f.matches("nigger"), "{line}");
    }
}

#[test]
fn a_punishment_that_lasts_no_time_is_refused() {
    let mut config = Config {
        mute_minutes: 0,
        ..Config::default()
    };
    assert!(
        config.check().is_err(),
        "mute_minutes = 0 with mute_after = 2"
    );
    config.mute_minutes = 10;
    config.tempban_hours = 0;
    assert!(
        config.check().is_err(),
        "tempban_hours = 0 with tempban_after = 3"
    );
    // Turned off, the length no longer matters.
    config.mute_after = 0;
    config.tempban_after = 0;
    assert!(config.check().is_ok());
}

#[test]
fn invisible_letters_dont_split_a_word() {
    // The Hangul fillers are letters that render as nothing; the others are no letters at all.
    let plain = Text::new("nigger");
    for c in [
        '\u{115F}',
        '\u{1160}',
        '\u{3164}',
        '\u{FFA0}',
        '\u{2800}',
        '\u{180E}',
        '\u{34F}',
        '\u{61C}',
        '\u{17B4}',
        '\u{17B5}',
        '\u{FE0F}',
        '\u{E0041}',
    ] {
        let t = Text::new(&format!("nig{c}ger"));
        assert_eq!(t.runs, plain.runs, "U+{:X} splits the word", c as u32);
        assert!(filter().matches(&format!("n{c}igger")), "U+{:X}", c as u32);
    }
}

#[test]
fn an_allowed_prefix_excuses_only_what_it_matches() {
    let f = filter();
    // Allowed on its own, but not as the start of a longer word with a listed one after it.
    assert!(!f.matches("snigger"));
    assert!(f.matches("sniggernigger"));
    assert!(f.matches("snigger.nigger"));
    assert!(f.matches("sniggerrnigger"));
    assert!(!f.matches("sniggerer"));
}

#[test]
fn an_allowed_whole_word_is_excused_though_a_prefix_would_leave_a_listed_word() {
    let f = Filter::new("!foobar\n!foo*\nbar");
    assert!(!f.matches("foobar"));
    // The prefix alone leaves `bar` behind, as in another word.
    assert!(f.matches("foobarx"));
    assert!(f.matches("bar"));
}

#[test]
fn a_prefix_excuses_every_repeat_of_its_last_letter() {
    let f = Filter::new("!ab*\nbc");
    assert!(!f.matches("abbc"));
    assert!(!f.matches("abbbbc"));
    assert!(f.matches("abbxbc"));
    assert!(f.matches("bc"));
}

#[test]
fn what_an_allowed_prefix_leaves_is_part_of_the_longer_word() {
    // An allow of the rest does not excuse it: the rest is no word of its own.
    let f = Filter::new("!foo*\n!bar\nbar");
    assert!(f.matches("foobar"));
    assert!(!f.matches("bar"));
    // Nor does an allowed prefix of the rest.
    let f = Filter::new("!foo*\n!bar*\nbarx");
    assert!(f.matches("foobarx"));
    assert!(!f.matches("foo"));
    // A whole-word block is a word as written: it does not strike the end of a longer word.
    let f = Filter::new("!foo*\n=bar");
    assert!(!f.matches("foobar"));
    assert!(f.matches("bar"));
    assert!(f.matches("a bar"));
    // A blocked word inside the left-over text still counts, and one inside the allowed part does not.
    let f = Filter::new("!foo*\nbar\noo");
    assert!(f.matches("foobar"));
    assert!(!f.matches("foo"));
}

#[test]
fn the_longest_allowed_prefix_decides_what_is_left_to_scan() {
    let f = Filter::new("!ab*\n!abc*\ncd\nef");
    // `abcd` is covered by `!abc*`; scanning after the shorter `!ab*` would flag `cd`.
    assert!(!f.matches("abcd"));
    // A blocked word after the longest prefix still counts.
    assert!(f.matches("abcef"));
    // An entirely allowed word is not flagged.
    assert!(!f.matches("abc"));
    assert!(!f.matches("ab"));
    // With only the shorter prefix matching, what it leaves is scanned.
    assert!(!f.matches("abxd"));
    assert!(f.matches("abef"));
}

#[test]
fn overlapping_allowed_prefixes_cost_one_scan() {
    // Many overlapping prefixes at the start of a long word each leave a scan of the rest.
    let f = Filter::new("!a*\n!ab*\n!aba*\n!abab*\nzz");
    let text = "ab".repeat(200);
    assert!(!f.matches(&text));
    assert!(f.matches(&format!("{text}zz")));
}

#[test]
fn every_styled_letter_is_read_as_its_plain_one() {
    let f = Filter::new("hello\nbrick\nzero");
    for text in [
        // Italic, script, fraktur and double-struck text: Unicode keeps some of their letters
        // among the letterlike symbols.
        "ℎ𝑒𝑙𝑙𝑜",
        "𝒽ℯ𝓁𝓁ℴ",
        "ℌ𝔢𝔩𝔩𝔬",
        "ℍ𝔼𝕃𝕃𝕆",
        "ℬℛℐ𝒞𝒦",
        "𝔅ℜℑℭ𝔎",
        "ℤ𝔼ℝ𝕆",
        // The Turkish dotted capital, and the Kelvin sign.
        "BRİCK",
        "BRIC\u{212a}",
    ] {
        assert!(f.matches(text), "{text}");
    }
    assert!(!f.matches("ℎ𝑒𝑙𝑝"));
}

#[test]
fn a_words_file_may_start_with_a_byte_order_mark() {
    let f = Filter::new("\u{feff}# my words\nhello\n");
    assert_eq!(f.len(), 1);
    assert!(f.matches("hello") && !f.matches("mywords"));
    // The first word keeps its mark: `=` blocks the whole word only.
    let f = Filter::new("\u{feff}=ass\n");
    assert!(f.matches("ass") && !f.matches("a class"));
}

#[test]
fn installed_word_list_preserves_moderation_files_and_explicit_guard_access() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-word-list-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let mutes = dir.join(MUTES_FILE);
    let original =
        r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000001","name":"Ann","until":null}]}"#;
    std::fs::write(&mutes, original).unwrap();
    std::fs::write(dir.join("words.txt"), "badword\n").unwrap();
    let log = dir.join("old.log");
    std::fs::write(&log, "old log\n").unwrap();
    let config = "[chat_filter]\nwords_file = \"words.txt\"\nlog = \"old.log\"\n";
    install();
    let matches = chat_guard::load_words(config, &dir).guard.unwrap();
    assert!(matches("a badword here"));
    assert!(!matches("hello"));
    // The historical API remains available for an explicit caller.
    let guard = load(config, &dir).guard.unwrap();
    assert_eq!(guard.muted(1, NOW).unwrap().name, "Ann");
    assert_eq!(std::fs::read_to_string(mutes).unwrap(), original);
    assert_eq!(std::fs::read_to_string(log).unwrap(), "old log\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn installed_word_list_honours_disabled_and_invalid_config() {
    let dir = Path::new("/nonexistent-horizon");
    assert!(
        load_words("[chat_filter]\nenabled = false\n", dir)
            .guard
            .is_none()
    );
    let invalid = load_words("[chat_filter]\nwindow_minutes = 0\n", dir);
    assert!(invalid.guard.is_none());
    assert!(invalid.log.iter().any(|(level, _)| *level == "ERROR"));
    let missing = load_words("[chat_filter]\nwords_file = \"missing.txt\"\n", dir);
    assert!(
        missing
            .log
            .iter()
            .any(|(level, line)| *level == "WARN" && line.contains("missing.txt"))
    );
    assert!(missing.guard.unwrap()("nigger"));
}
