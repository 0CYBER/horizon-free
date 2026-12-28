use super::*;
struct Mem(HashMap<String, Vec<u8>>);
impl ResourceSource for Mem {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.0.get(path).cloned()
    }
}
/// A bundled lang file, read without the code under test: proofreaders change translations at any
/// time (docs/translations.md), so the files say what to expect.
fn bundled(code: &str) -> HashMap<String, String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../horizon-client/assets/horizon/lang")
        .join(format!("{code}.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
#[test]
fn bundled_horizon_strings_follow_the_language() {
    // No prepared resources at all: the namespace is compiled in.
    let empty = Mem(HashMap::new());
    let en = Language::load(&[&empty], "en_us");
    let translated = |language: &Language, code: &str, key: &str| {
        let text = &bundled(code)[key];
        assert_eq!(language.get(key), Some(text.as_str()), "{code}");
        assert_ne!(en.get(key), Some(text.as_str()), "{code}");
    };
    assert_eq!(en.get("horizon.options.controller"), Some("Controller"));
    let ru = Language::load(&[&empty], "ru_ru");
    translated(&ru, "ru_ru", "horizon.options.controller");
    // A key ru_ru.json lacks is no gap on screen: `load` layers en_us under every
    // language, so it shows the English (#12714). `tools/lang_coverage.py` lists them.
    assert_eq!(en.get("horizon.pages.mods"), Some("Mods"));
    translated(&ru, "ru_ru", "horizon.pages.mods");
    let zh = Language::load(&[&empty], "zh_cn");
    translated(&zh, "zh_cn", "horizon.options.controller");
    translated(&zh, "zh_cn", "horizon.pages.mods");
    translated(&zh, "zh_cn", "Preset");
    translated(&zh, "zh_cn", "%s chunks");
    // Not every bundle is complete: the en_us layer is in every map, so a
    // missing key falls back to English (no bundle exists for xx_xx).
    translated(&zh, "zh_cn", "LOD Distance");
    let xx = Language::load(&[&empty], "xx_xx");
    assert_eq!(xx.get("horizon.mods.not_built"), Some(" (Not built)"));
    let pl = Language::load(&[&empty], "pl_pl");
    translated(&pl, "pl_pl", "horizon.options.controller");
    translated(&pl, "pl_pl", "horizon.options.vibration");
    let uk = Language::load(&[&empty], "uk_ua");
    translated(&uk, "uk_ua", "horizon.options.on_screen_keyboard");
    let tr = Language::load(&[&empty], "tr_tr");
    translated(&tr, "tr_tr", "horizon.options.controller");
    let es = Language::load(&[&empty], "es_es");
    translated(&es, "es_es", "horizon.options.controller");
    // German and French, and their regional variants on the same file
    // (Swiss German without "ß").
    let de = Language::load(&[&empty], "de_de");
    translated(&de, "de_de", "horizon.osk.close");
    let fr = Language::load(&[&empty], "fr_fr");
    translated(&fr, "fr_fr", "horizon.osk.close");
    for (code, base) in [("de_at", &de), ("fr_ca", &fr), ("fr_ch", &fr)] {
        let variant = Language::load(&[&empty], code);
        assert_eq!(variant.map(), base.map(), "{code}");
    }
    let de_ch = Language::load(&[&empty], "de_ch");
    let close = bundled("de_de")["horizon.osk.close"].replace('ß', "ss");
    assert_eq!(de_ch.get("horizon.osk.close"), Some(close.as_str()));
    assert!(de_ch.map().values().all(|v| !v.contains('ß')));
    assert_eq!(de_ch.len(), de.len());
    let es_ve = Language::load(&[&empty], "es_ve");
    translated(&es_ve, "es_es", "horizon.options.on_screen_keyboard");
}

#[test]
fn a_lang_files_number_formats_load_as_string_formats() {
    // Expected from java.util.regex on Language.UNSUPPORTED_FORMAT_PATTERN, replaceAll("%$1s").
    let cases = [
        ("%d", "%s"),
        ("Stored: %d / %d", "Stored: %s / %s"),
        ("%1$d of %2$d", "%1$s of %2$s"),
        ("%.2f AE/t", "%s AE/t"),
        ("%5d", "%s"),
        ("%3.1f%%", "%s%%"),
        ("%%d", "%%s"),
        ("%1$s and %2$.1f", "%1$s and %2$s"),
        ("%12$5.2f", "%12$s"),
        ("%d%d", "%s%s"),
        ("%1d$", "%s$"),
        ("Läuft %d%%", "Läuft %s%%"),
        ("100%", "100%"),
        ("%1$", "%1$"),
        ("%x", "%x"),
        ("%$d", "%$d"),
        ("%\u{661}d", "%\u{661}d"),
    ];
    let strict =
        serde_json::to_vec(&serde_json::Map::from_iter(cases.iter().enumerate().map(
            |(i, (from, _))| (format!("test.{i}"), serde_json::Value::from(*from)),
        )))
        .unwrap();
    // The lenient reader's path too: a commented file.
    let lenient = b"# a mod's text\n{test.lenient: 'Energy: %.1f / %1$d'}".to_vec();
    let pack = Mem(HashMap::from([
        ("assets/minecraft/lang/en_us.json".to_owned(), strict),
        ("assets/horizon/lang/en_us.json".to_owned(), lenient),
    ]));
    let en = Language::load_with(&[&pack], "en_us", &[]);
    for (i, (from, to)) in cases.iter().enumerate() {
        assert_eq!(en.get(&format!("test.{i}")), Some(*to), "{from}");
    }
    assert_eq!(en.get("test.lenient"), Some("Energy: %s / %1$s"));
    // And the text then fills in its arguments.
    let ((), missing) = scoped(en, || {
        assert_eq!(tr("test.1", &[&3, &64]), "Stored: 3 / 64");
        assert_eq!(tr("test.2", &[&1, &2]), "1 of 2");
    });
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn a_crates_text_loads_after_the_engines_and_before_packs() {
    static CRATE: &[(&str, &str)] = &[
        (
            "en_us",
            r#"{"test.crate.hello": "Hello", "horizon.osk.close": "Shut", "test.crate.packed": "Crate"}"#,
        ),
        (
            "de_de",
            r#"{"test.crate.hello": "Grüß dich", "horizon.osk.close": "Zu"}"#,
        ),
        ("fr_fr", r#"{"test.crate.hello": "Bonjour"}"#),
    ];
    let pack = Mem(HashMap::from([(
        "assets/horizon/lang/en_us.json".to_owned(),
        br#"{"test.crate.packed": "Pack"}"#.to_vec(),
    )]));
    let load = |code| Language::load_with(&[&pack], code, &[CRATE]);
    let en = load("en_us");
    assert_eq!(en.get("test.crate.hello"), Some("Hello"));
    // The engine's own file wins on a key both have; a pack wins over both.
    assert_eq!(en.get("horizon.osk.close"), Some("Close"));
    assert_eq!(en.get("test.crate.packed"), Some("Pack"));
    let de = load("de_de");
    assert_eq!(de.get("test.crate.hello"), Some("Grüß dich"));
    let close = &bundled("de_de")["horizon.osk.close"];
    assert_eq!(de.get("horizon.osk.close"), Some(close.as_str()));
    assert_ne!(close, "Zu");
    // Regional variants read their language's file, as the engine's do.
    assert_eq!(load("de_ch").get("test.crate.hello"), Some("Grüss dich"));
    assert_eq!(load("fr_ca").get("test.crate.hello"), Some("Bonjour"));
    // A language the crate lacks falls back to its English.
    assert_eq!(load("pl_pl").get("test.crate.hello"), Some("Hello"));
    // Without crate files, nothing changes.
    let plain = Language::load_with(&[&pack], "de_de", &[]);
    assert_eq!(plain.get("test.crate.hello"), None);
    assert_eq!(plain.len() + 1, de.len());
}

#[test]
fn a_scoped_language_is_the_calling_threads_and_reports_what_it_lacks() {
    let empty = Mem(HashMap::new());
    let outside = code();
    let ((german, english_only, fallback, elsewhere), missed) =
        scoped(Language::load(&[&empty], "de_de"), || {
            (
                get("horizon.osk.close"),
                get("horizon.no_such_key"),
                get_or("horizon.no_fallback", "English"),
                // Another thread keeps the process-wide language.
                std::thread::spawn(code).join().unwrap(),
            )
        });
    assert_eq!(german, "Schließen");
    assert_eq!(english_only, "horizon.no_such_key");
    assert_eq!(fallback, "English");
    assert_eq!(elsewhere, outside);
    assert_eq!(missed, ["horizon.no_such_key", "horizon.no_fallback"]);
    // The scope ends with its closure.
    assert_eq!(code(), outside);
}

#[test]
fn scopes_nest_and_end_when_their_closure_panics() {
    let empty = Mem(HashMap::new());
    let outside = code();
    let (inner, missed) = scoped(Language::load(&[&empty], "fr_fr"), || {
        let (inner, inner_missed) = scoped(Language::load(&[&empty], "pl_pl"), || {
            (code(), get("horizon.inner_miss"))
        });
        assert_eq!(inner_missed, ["horizon.inner_miss"]);
        assert_eq!(code(), "fr_fr");
        inner.0
    });
    assert_eq!(inner, "pl_pl");
    assert!(missed.is_empty());
    let panicked = std::panic::catch_unwind(|| {
        scoped(Language::load(&[&Mem(HashMap::new())], "de_de"), || {
            panic!("a test failed inside a scope")
        })
    });
    assert!(panicked.is_err());
    assert_eq!(code(), outside);
}

/// `crates/horizon-client/assets/horizon/lang`, where Horizon's own strings live.
fn bundled_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../horizon-client/assets/horizon/lang")
}
/// The crates whose own lang files the game loads (`crates/<name>/assets/lang`,
/// registered through `horizon_hooks::lang`), with that folder.
fn crate_lang_dirs() -> Vec<(String, std::path::PathBuf)> {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut dirs: Vec<_> = std::fs::read_dir(&crates)
        .unwrap()
        .flatten()
        .map(|e| (e.file_name().into_string().unwrap(), e.path()))
        .map(|(name, path)| (name, path.join("assets/lang")))
        .filter(|(_, dir)| dir.join("en_us.json").is_file())
        .collect();
    dirs.sort();
    dirs
}
/// The keys of a flat bundled file in file order, duplicates included (a map
/// would keep only the last of two equal keys). One `"key": "value"` per line.
fn file_keys(body: &str) -> Vec<String> {
    body.lines()
        .filter(|line| line.starts_with("  \""))
        .map(|line| {
            serde_json::Deserializer::from_str(line.trim_start())
                .into_iter::<String>()
                .next()
                .and_then(Result::ok)
                .unwrap_or_else(|| panic!("no key on line {line}"))
        })
        .collect()
}
/// How the game reads `text` as a template, walked by the formatter's own parser
/// (`crate::text::walk_template`): the argument indices it fills in, once per use and
/// sorted, and its literal text; `None` where it shows the template as written whatever the
/// arguments (`%d`, `%q`, a `%` at the end, `%0$s`). `tools/lang_coverage.py` mirrors it.
fn template(text: &str) -> Option<(Vec<usize>, String)> {
    use crate::text::{TemplatePiece, TemplateWalk, walk_template};
    use std::ops::ControlFlow;
    let mut fields = Vec::new();
    let mut literal = String::new();
    let walk = walk_template(text, |piece| match piece {
        // `%0$s`: no call has an argument at usize::MAX.
        TemplatePiece::Argument(usize::MAX) => ControlFlow::Break(()),
        TemplatePiece::Argument(index) => {
            fields.push(index);
            ControlFlow::Continue(())
        }
        TemplatePiece::Literal(text) => {
            literal.push_str(text);
            ControlFlow::Continue(())
        }
    });
    if walk != TemplateWalk::Done {
        return None;
    }
    fields.sort_unstable();
    Some((fields, literal))
}
/// The keys whose English text the game cannot format: read as plain text, never formatted.
/// The list may only shrink: `a_listed_unformattable_key_still_cannot_be_formatted` pins it.
fn unformattable() -> HashMap<String, String> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tools/lang_unformattable.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}
/// Unicode's bidirectional embedding, override and isolate controls.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// What is wrong with one translated `value` of `key`, if anything: the game cannot format
/// it (it would show the template as written, `%s` and all), it fills in other arguments
/// than English, it drops the percent sign English writes as `%%`, or it carries a control
/// character. A line break is always allowed, a tab and a bidi control only where English
/// has one.
fn entry_problem(
    key: &str,
    value: &str,
    english: &str,
    plain: &HashMap<String, String>,
) -> Option<&'static str> {
    let (read, wanted) = (template(value), template(english));
    if plain.contains_key(key) {
        if read.map(|t| t.0).unwrap_or_default() != wanted.map(|t| t.0).unwrap_or_default() {
            return Some("is read as plain text and must fill in no argument");
        }
    } else {
        let Some((fields, literal)) = read else {
            return Some("is a template the game cannot format");
        };
        if wanted.as_ref().map(|t| &t.0) != Some(&fields) {
            return Some("changes the placeholders of the English text");
        }
        if english.contains("%%") && !literal.contains('%') {
            return Some("drops the percent sign the English text shows");
        }
    }
    text_problem(english, value).map(|rule| match rule {
        "control" => "carries a control character its English text lacks",
        "invisible" => "carries an invisible character its English text lacks",
        "combining_marks" => "stacks more combining marks than its English text allows",
        "bidi" => "opens bidi controls it does not close, or more than its English text",
        "formatting_code" => "has other `§` formatting codes than its English text",
        "line_break" => "has more line breaks than twice its English text's",
        "length" => "is longer than its English text allows",
        _ => "has a longer unbroken run than its English text allows",
    })
}

/// At most this many times the English length in characters, or the English length plus
/// `LENGTH_SLACK`, whichever is more; the longest run without a break is `MAX_RUN`, and the
/// most combining marks in a row `MAX_MARKS`, unless English has more. The same as
/// `tools/lang_coverage.py`.
const LENGTH_FACTOR: usize = 4;
const LENGTH_SLACK: usize = 80;
const MAX_RUN: usize = 60;
const MAX_MARKS: usize = 4;

fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{200b}' | '\u{2060}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{ad}' | '\u{34f}'
        | '\u{180e}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
        | '\u{17b4}' | '\u{17b5}'
        | '\u{2061}'..='\u{2065}'
        | '\u{206a}'..='\u{206f}'
        | '\u{fff0}'..='\u{fffb}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e00ff}'
        | '\u{e01f0}'..='\u{e0fff}'
        | '\u{fdd0}'..='\u{fdef}'
        | '\u{e000}'..='\u{f8ff}'
        | '\u{f0000}'..='\u{ffffd}'
        | '\u{100000}'..='\u{10fffd}')
        || ((c as u32) & 0xfffe) == 0xfffe
}
fn is_variation_selector(c: char) -> bool {
    matches!(c,
        '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' | '\u{180b}'..='\u{180d}' | '\u{180f}')
}
/// One of the sorted, disjoint range lists of `tools/lang_unicode_tables.json`, which
/// `tools/gen_lang_unicode_tables.py` writes from the Unicode Character Database and
/// `tools/lang_coverage.py` reads too: std has no general category or script.
fn in_table(name: &str, c: char) -> bool {
    type Tables = HashMap<String, Vec<(u32, u32)>>;
    static TABLES: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tools/lang_unicode_tables.json"
        );
        let body: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        ["spaceless", "combining", "transparent"]
            .into_iter()
            .map(|key| {
                let ranges = serde_json::from_value(body[key].clone()).unwrap();
                (key.to_owned(), ranges)
            })
            .collect()
    });
    let ranges = &tables[name];
    let at = ranges.partition_point(|&(_, high)| high < c as u32);
    ranges.get(at).is_some_and(|&(low, _)| low <= c as u32)
}
/// The legacy codes in `text` in order, ASCII ones lowercased: a `§` takes the character
/// after it, whatever it is, and neither is drawn (`Text::resolve_legacy`); a `§` at the end
/// is a code of its own.
fn formatting_codes(text: &str) -> Vec<Option<char>> {
    let mut found = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            found.push(chars.next().map(|code| code.to_ascii_lowercase()));
        }
    }
    found
}
/// The most characters one token holds that the game's wrapper cannot break inside: a token
/// is what lies between spaces and line breaks (`Font::split_lines` breaks there only), and
/// letters of a script written without spaces do not count, since a line of them is cut
/// where it overflows.
fn longest_run(text: &str) -> usize {
    text.split(['\n', ' '])
        .map(|token| token.chars().filter(|&c| !in_table("spaceless", c)).count())
        .max()
        .unwrap_or(0)
}
/// The most combining marks in a row; a transparent character between them (a joiner, a
/// direction mark, an emoji modifier) neither counts nor ends the row.
fn most_marks(text: &str) -> usize {
    let (mut most, mut current) = (0, 0);
    for c in text.chars().filter(|&c| !in_table("transparent", c)) {
        current = if in_table("combining", c) {
            current + 1
        } else {
            0
        };
        most = most.max(current);
    }
    most
}
/// Every bidi embedding, override and isolate `text` opens it closes, nested, and no more of
/// each than English opens.
fn bidi_balanced(english: &str, text: &str) -> bool {
    let embedding = |c: char| matches!(c, '\u{202a}' | '\u{202b}' | '\u{202d}' | '\u{202e}');
    let isolate = |c: char| matches!(c, '\u{2066}'..='\u{2068}');
    let count = |s: &str, c: char| s.chars().filter(|&x| x == c).count();
    if text
        .chars()
        .filter(|&c| embedding(c) || isolate(c))
        .any(|c| count(text, c) > count(english, c))
    {
        return false;
    }
    let mut open = Vec::new();
    for c in text.chars() {
        if embedding(c) || isolate(c) {
            open.push(c);
        } else if c == '\u{202c}' || c == '\u{2069}' {
            let closes: fn(char) -> bool = if c == '\u{202c}' { embedding } else { isolate };
            if !open.pop().is_some_and(closes) {
                return false;
            }
        }
    }
    open.is_empty()
}
/// The first rule `text`, a translation of `english`, breaks, by its name in
/// `tests/fixtures/translation_text_rules.json`: what it may carry beyond its placeholders.
fn text_problem(english: &str, text: &str) -> Option<&'static str> {
    let stray = text.chars().any(|c| match c {
        '\n' => false,
        '\t' => !english.contains('\t'),
        c if is_bidi_control(c) => !english.contains(c),
        c => c.is_control(),
    });
    if stray {
        return Some("control");
    }
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if is_invisible(c) && !english.contains(c)
            || is_variation_selector(c)
                && previous.is_none_or(|p| p.is_whitespace() || is_variation_selector(p))
        {
            return Some("invisible");
        }
        previous = Some(c);
    }
    if most_marks(text) > MAX_MARKS.max(most_marks(english)) {
        return Some("combining_marks");
    }
    if !bidi_balanced(english, text) {
        return Some("bidi");
    }
    if formatting_codes(text) != formatting_codes(english) {
        return Some("formatting_code");
    }
    let breaks = |s: &str| s.matches('\n').count();
    if breaks(text) > 2 * breaks(english) {
        return Some("line_break");
    }
    let length = english.chars().count();
    if text.chars().count() > (LENGTH_FACTOR * length).max(length + LENGTH_SLACK) {
        return Some("length");
    }
    (longest_run(text) > MAX_RUN.max(longest_run(english))).then_some("unbroken_run")
}

#[test]
fn translated_text_keeps_what_its_english_allows() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/translation_text_rules.json"
    );
    let fixture: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let (english, text) = (
            case["english"].as_str().unwrap(),
            case["text"].as_str().unwrap(),
        );
        assert_eq!(
            text_problem(english, text),
            case["rule"].as_str(),
            "{}",
            case["case"]
        );
    }
}

#[test]
fn a_translation_the_game_cannot_format_or_with_a_control_character_is_refused() {
    let plain = HashMap::from([("plain".to_owned(), String::new())]);
    let problem = |value: &str, english: &str| entry_problem("k", value, english, &plain);
    assert_eq!(problem("%2$s, %1$s", "%s and %s"), None);
    assert_eq!(problem("50% off %s, %%", "%s"), None);
    assert_eq!(problem("50 % de %s", "50%% off %s"), None);
    assert_eq!(problem("line\nnext", "one\ntwo"), None);
    assert_eq!(problem("a\u{2067}b\u{2069}", "\u{2067}x\u{2069}"), None);
    for (value, english) in [
        ("%s %q", "%s %s"),
        ("%s in %", "%s in"),
        ("%d", "%s"),
        ("%s", "%s and %s"),
        ("%s %s", "%s"),
        ("%1$s %1$s", "%s %s"),
        // Past any argument count a probe would supply, and an index no call has.
        ("Durability %33$s", "Durability"),
        ("%0$s", "%0$s"),
        // Text that looks like a filled-in argument is still text.
        ("\u{e000}0\u{e001}", "%s"),
        ("50 off %s", "50%% off %s"),
    ] {
        assert!(
            problem(value, english).is_some(),
            "{value:?} for {english:?}"
        );
    }
    for value in [
        "a\u{1b}[0m",
        "a\tb",
        "a\u{7f}",
        "a\u{85}",
        "a\u{202e}b",
        "a\u{2066}b",
    ] {
        assert!(problem(value, "a b").is_some(), "{value:?}");
    }
    // A key read as plain text is held to filling in nothing.
    assert_eq!(
        entry_problem("plain", "En %", "Durability in %", &plain),
        None
    );
    assert!(entry_problem("plain", "En %s", "Durability in %", &plain).is_some());
    assert!(entry_problem("plain", "En %33$s", "Durability in %", &plain).is_some());
}

#[test]
fn a_listed_unformattable_key_still_cannot_be_formatted() {
    let en: HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(bundled_dir().join("en_us.json")).unwrap())
            .unwrap();
    let listed = unformattable();
    // Growing the list takes changing this test (and tests/test_lang_coverage.py's twin).
    let mut keys: Vec<&str> = listed.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["horizon.pvp.hud_armour_percent"]);
    for key in listed.keys() {
        let english = en
            .get(key)
            .unwrap_or_else(|| panic!("{key} is not in en_us.json"));
        assert_eq!(
            template(english),
            None,
            "{key} formats now: take it off tools/lang_unformattable.json"
        );
    }
}

#[test]
#[ignore = "daily"]
fn bundled_files_are_served_and_have_no_stale_or_repeated_keys() {
    let engine = check_lang_dir(&bundled_dir(), true);
    assert!(
        engine.1 >= 7,
        "found {} bundled lang files in {}",
        engine.1,
        bundled_dir().display()
    );
    // A crate's files pass the same checks. Its keys are its own: on a key the engine's
    // files also have, the engine's text would win and hide the crate's.
    for (name, dir) in crate_lang_dirs() {
        let (en, _) = check_lang_dir(&dir, false);
        for key in en.keys() {
            assert!(
                !engine.0.contains_key(key),
                "{name}: {key} is also the engine's"
            );
        }
    }
}

/// The checks every lang folder passes: flat maps, no repeated key, no key en_us lacks, text
/// the game can format with the same arguments as English, no control character English
/// lacks, no empty text. Its en_us and how many files it has.
fn check_lang_dir(dir: &std::path::Path, bundled: bool) -> (HashMap<String, String>, usize) {
    let en_body = std::fs::read_to_string(dir.join("en_us.json")).unwrap();
    let en: HashMap<String, String> = serde_json::from_str(&en_body).unwrap();
    let plain = unformattable();
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name().into_string().unwrap();
        let Some(code) = name.strip_suffix(".json") else {
            continue;
        };
        seen += 1;
        // A file that Bundled::read does not name is never loaded.
        let path = format!("assets/horizon/lang/{name}");
        assert!(
            !bundled || Bundled.read(&path).is_some(),
            "{name} is not served by Bundled"
        );
        let body = std::fs::read_to_string(entry.path()).unwrap();
        let map: HashMap<String, String> = serde_json::from_str(&body)
            .unwrap_or_else(|e| panic!("{name} is not a flat string map: {e}"));
        let keys = file_keys(&body);
        assert_eq!(
            keys.len(),
            map.len(),
            "{name} repeats a key or has a multi-line entry"
        );
        for (key, value) in &map {
            // Stale: the code no longer asks for it, or it was renamed in en_us only.
            let english = en
                .get(key)
                .unwrap_or_else(|| panic!("{code}: {key} is not in en_us.json"));
            if let Some(problem) = entry_problem(key, value, english, &plain) {
                panic!("{code}: {key} {problem}: {value:?}");
            }
            assert!(!value.trim().is_empty(), "{code}: {key} is empty");
        }
    }
    (en, seen)
}

/// The crates whose `horizon.` keys must be in en_us.json.
const CLIENT_CRATES: [&str; 4] = [
    "horizon-client",
    "horizon-client-render",
    "horizon-client-core",
    "horizon-client-input",
];

/// The Rust sources of `krates`, or of every crate under `crates/` when it is empty.
fn crate_sources(krates: &[&str]) -> Vec<std::path::PathBuf> {
    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    if krates.is_empty() {
        for entry in std::fs::read_dir(&crates).unwrap().flatten() {
            rust_files(&entry.path().join("src"), &mut files);
        }
    }
    for krate in krates {
        rust_files(&crates.join(krate).join("src"), &mut files);
    }
    assert!(files.len() > 100, "found only {} sources", files.len());
    files
}

/// A sentence key (the English text itself, not a `horizon.` id) that no
/// source names as a string literal is text the game no longer shows: its
/// rewording left it behind in every language (#13802).
#[test]
#[ignore = "daily"]
fn every_sentence_key_in_en_us_is_one_the_code_names() {
    let en: HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(bundled_dir().join("en_us.json")).unwrap())
            .unwrap();
    // Every crate: a feature moved out of the client crates keeps its strings.
    let code: String = crate_sources(&[])
        .iter()
        .map(|file| std::fs::read_to_string(file).unwrap())
        .collect();
    let sentences: Vec<&String> = en.keys().filter(|k| !k.starts_with("horizon.")).collect();
    assert!(
        sentences.len() > 100,
        "found only {} sentence keys",
        sentences.len()
    );
    // Every quote in the sources opens a candidate literal that runs to the next
    // unescaped quote, quotes included. A needle is a quote, escaped text and a
    // quote, so wherever it occurs it is exactly such a slice, and one pass
    // over the sources replaces a `contains` scan per key.
    let bytes = code.as_bytes();
    let mut literals: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (start, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'"') {
        let mut at = start + 1;
        while at < bytes.len() && bytes[at] != b'"' {
            at += if bytes[at] == b'\\' { 2 } else { 1 };
        }
        if at < bytes.len() {
            literals.insert(&code[start..=at]);
        }
    }
    // A JSON string literal escapes `"` and `\` as Rust's does.
    let mut dead: Vec<&str> = sentences
        .into_iter()
        .filter(|key| !literals.contains(serde_json::to_string(key).unwrap().as_str()))
        .map(String::as_str)
        .collect();
    dead.sort_unstable();
    assert!(
        dead.is_empty(),
        "en_us.json keys no code asks for: {dead:#?}"
    );
}

#[test]
fn every_horizon_key_the_code_names_is_in_en_us() {
    let english = |dir: &std::path::Path| -> HashMap<String, String> {
        serde_json::from_str(&std::fs::read_to_string(dir.join("en_us.json")).unwrap()).unwrap()
    };
    let mut en = english(&bundled_dir());
    let mut krates = CLIENT_CRATES.to_vec();
    // A crate that ships lang files names its keys in its own sources.
    let lang_dirs = crate_lang_dirs();
    for (name, dir) in &lang_dirs {
        en.extend(english(dir));
        krates.push(name);
    }
    let mut found = 0;
    for file in crate_sources(&krates) {
        let text = std::fs::read_to_string(&file).unwrap();
        for (at, _) in text.match_indices("\"horizon.") {
            let rest = &text[at + 1..];
            let Some(end) = rest.find('"') else { continue };
            let key = &rest[..end];
            // A key is `horizon.<group>.<name>`: lower-case letters, digits and `_`
            // between the dots. A key built at run time has a brace; a file name
            // has one dot; the server addresses that look like keys are listed.
            const NOT_KEYS: &[&str] = &["horizon.bunchy7s.dev"];
            let key_like = key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.".contains(&b));
            if key.matches('.').count() < 2 || !key_like || NOT_KEYS.contains(&key) {
                continue;
            }
            found += 1;
            assert!(
                en.contains_key(key),
                "{} names {key}, which is not in en_us.json",
                file.display()
            );
        }
    }
    assert!(found > 50, "found only {found} key names");
}

#[test]
fn layers_selected_language_over_english() {
    let base = Mem(HashMap::from([
        ("assets/minecraft/lang/en_us.json".into(), br#"{"a":"Apple","b":"Banana"}"#.to_vec()),
        ("assets/minecraft/lang/fr_fr.json".into(), br#"{"a":"Pomme"}"#.to_vec()),
        ("assets/pack.mcmeta".into(), r#"{"language":{"fr_fr":{"name":"Français","region":"France"},"de_de":{"name":"Deutsch","region":"Deutschland"}}}"#.as_bytes().to_vec()),
    ]));
    let pack = Mem(HashMap::from([(
        "assets/minecraft/lang/fr_fr.json".into(),
        br#"{"b":"Banane"}"#.to_vec(),
    )]));
    let sources: [&dyn ResourceSource; 2] = [&base, &pack];
    let fr = Language::load(&sources, "fr_fr");
    assert_eq!(fr.get("a"), Some("Pomme"));
    assert_eq!(fr.get("b"), Some("Banane"));
    let langs = available(&sources);
    // de_de has no file, so only English and French are offered.
    assert_eq!(
        langs.iter().map(|l| l.code.as_str()).collect::<Vec<_>>(),
        ["en_us", "fr_fr"]
    );
    assert_eq!(langs[1].label(), "Français (France)");
}

#[test]
fn languages_are_listed_without_reading_their_files() {
    struct NoLangReads;
    impl ResourceSource for NoLangReads {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            assert!(!path.contains("/lang/"), "read {path}");
            (path == "assets/pack.mcmeta").then(|| {
                br#"{"language":{"fr_fr":{"name":"French"},"de_de":{"name":"German"}}}"#.to_vec()
            })
        }
        fn exists(&self, path: &str) -> bool {
            path == "assets/minecraft/lang/fr_fr.json"
        }
    }
    let langs = available(&[&NoLangReads]);
    assert_eq!(
        langs.iter().map(|l| l.code.as_str()).collect::<Vec<_>>(),
        ["en_us", "fr_fr"]
    );
}

fn read(body: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    read_lang_file(body.as_bytes(), &mut map);
    map
}
fn entries(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn a_plain_json_lang_file_reads_as_before() {
    let body = "{\"a\": \"Apple \\\"quoted\\\" \\u00e9\", \"b\": \"\", \"a\": \"Again\"}";
    let strict: HashMap<String, String> = serde_json::from_str(body).unwrap();
    assert_eq!(read(body), strict);
    assert_eq!(read(body), entries(&[("a", "Again"), ("b", "")]));
}

#[test]
fn lang_files_read_with_comments() {
    let want = entries(&[("a", "Apple"), ("b", "Banana # not a comment // either")]);
    for body in [
        "# header\n{\n# a comment\n\"a\": \"Apple\",\n\"b\": \"Banana # not a comment // either\"\n}\n",
        "// header\n{\"a\": \"Apple\", // after\n\"b\": \"Banana # not a comment // either\"}",
        "/* header\n over lines */{\"a\": /* inline */ \"Apple\", \"b\": \"Banana # not a comment // either\"}",
    ] {
        assert_eq!(read(body), want, "{body}");
    }
}

#[test]
fn lang_files_read_unquoted_and_single_quoted_names_and_values() {
    assert_eq!(
        read("{a: 'Apple', 'b': \"Banana\", c: Cherry}"),
        entries(&[("a", "Apple"), ("b", "Banana"), ("c", "Cherry")])
    );
    // A single-quoted string may hold a double quote, and the reverse.
    assert_eq!(
        read("{'a': 'say \"hi\"', \"b\": \"it's\"}"),
        entries(&[("a", "say \"hi\""), ("b", "it's")])
    );
}

#[test]
fn lang_files_read_raw_control_characters_in_strings() {
    assert_eq!(
        read("{\"a\": \"tab\there\", \"b\": \"two\nlines\"}"),
        entries(&[("a", "tab\there"), ("b", "two\nlines")])
    );
}

#[test]
fn lang_files_read_gson_separators_and_a_byte_order_mark() {
    assert_eq!(
        read("\u{feff}{\"a\" = \"Apple\"; \"b\" => \"Banana\"}"),
        entries(&[("a", "Apple"), ("b", "Banana")])
    );
    // A trailing comma before `}` is not JSON even to Gson's lenient reader.
    assert_eq!(read("{# c\n\"a\": \"Apple\",}"), HashMap::new());
}

#[test]
fn numbers_and_booleans_read_as_their_text() {
    // GsonHelper.convertToString: a primitive reads as its text.
    assert_eq!(
        read("{\"a\": 1.50, \"b\": true, \"c\": -2e3}"),
        entries(&[("a", "1.50"), ("b", "true"), ("c", "-2e3")])
    );
}

#[test]
fn a_value_that_is_no_text_ends_the_file_there() {
    assert_eq!(
        read("# c\n{\"a\": \"Apple\", \"b\": [\"x\"], \"c\": \"Cherry\"}"),
        entries(&[("a", "Apple")])
    );
    assert_eq!(read("{\"a\": null, \"b\": \"Banana\"}"), HashMap::new());
}

#[test]
fn a_lang_file_that_is_not_json_adds_nothing() {
    for body in [
        "# c\n{\"a\": \"Apple\"",
        "[\"a\"]",
        "\"a\"",
        "",
        "{\"a\": \"Apple\"} {",
    ] {
        assert_eq!(read(body), HashMap::new(), "{body:?}");
    }
}

#[test]
fn a_pack_lang_file_with_comments_layers_over_english() {
    let base = Mem(HashMap::from([(
        "assets/minecraft/lang/en_us.json".into(),
        br#"{"a":"Apple","b":"Banana"}"#.to_vec(),
    )]));
    let pack = Mem(HashMap::from([(
        "assets/minecraft/lang/fr_fr.json".into(),
        b"{\n# Fruits\n\"a\": \"Pomme\"\n}\n".to_vec(),
    )]));
    let sources: [&dyn ResourceSource; 2] = [&base, &pack];
    let fr = Language::load(&sources, "fr_fr");
    assert_eq!(fr.get("a"), Some("Pomme"));
    assert_eq!(fr.get("b"), Some("Banana"));
}

/// Every lang file of a downloaded pack, e.g. BACAP Language Pack:
/// `HORIZON_LANG_PACK_DIR=<pack>/assets/minecraft/lang cargo test -p horizon-client-core
/// lang::tests::every_lang_file_of_a_pack_reads -- --ignored --nocapture`.
#[test]
#[ignore = "needs a downloaded pack in HORIZON_LANG_PACK_DIR"]
fn every_lang_file_of_a_pack_reads() {
    let Ok(dir) = std::env::var("HORIZON_LANG_PACK_DIR") else {
        return;
    };
    let mut failed = Vec::new();
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        let bytes = std::fs::read(&path).unwrap();
        let strict = serde_json::from_slice::<HashMap<String, String>>(&bytes).is_ok();
        let mut map = HashMap::new();
        read_lang_file(&bytes, &mut map);
        // An independent count: the distinct `"name":` that start a line.
        let text = String::from_utf8_lossy(&bytes);
        let names: std::collections::HashSet<&str> = text
            .lines()
            .filter_map(|line| {
                let rest = line.trim_start().strip_prefix('"')?;
                let mut escaped = false;
                let end = rest.char_indices().find_map(|(i, c)| {
                    let close = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    close.then_some(i)
                })?;
                rest[end + 1..]
                    .trim_start()
                    .starts_with(':')
                    .then(|| &rest[..end])
            })
            .collect();
        println!(
            "{}: strict {strict}, {} keys, {} names",
            path.display(),
            map.len(),
            names.len()
        );
        if map.is_empty() || map.len() != names.len() {
            failed.push(path);
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
