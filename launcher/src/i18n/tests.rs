use super::*;
use std::collections::BTreeSet;
use std::path::Path;

/// Every Rust file of the launcher's sources.
fn sources(dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(std::fs::read_to_string(path).unwrap());
        }
    }
}

/// Read Rust tokens rather than quote positions: whitespace, comments, escaped and raw strings
/// must not hide a call or turn a quoted example into one. Recurse into macro bodies too.
fn strings_in(
    tokens: proc_macro2::TokenStream,
    asked: &mut BTreeSet<String>,
    all: &mut BTreeSet<String>,
) {
    use proc_macro2::{Delimiter, TokenTree};
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            TokenTree::Ident(name) if name == "tr" || name == "trf" => {
                if let Some(TokenTree::Group(args)) = tokens.peek() {
                    if args.delimiter() == Delimiter::Parenthesis {
                        if let Some(TokenTree::Literal(value)) = args.stream().into_iter().next() {
                            if let Ok(value) = syn::parse_str::<syn::LitStr>(&value.to_string()) {
                                asked.insert(value.value());
                            }
                        }
                    }
                }
            }
            TokenTree::Group(group) => strings_in(group.stream(), asked, all),
            TokenTree::Literal(value) => {
                if let Ok(value) = syn::parse_str::<syn::LitStr>(&value.to_string()) {
                    all.insert(value.value());
                }
            }
            _ => {}
        }
    }
}

/// The English strings requested directly, plus every literal (some reach `tr` via a widget or
/// constant). The tables' shared key set below covers those indirect translations.
fn strings() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/horizon-mod-package/src"),
        &mut files,
    );
    let (mut asked, mut all) = (BTreeSet::new(), BTreeSet::new());
    for file in &files {
        strings_in(
            file.parse().expect("valid Rust tokens"),
            &mut asked,
            &mut all,
        );
    }
    (asked, all)
}

#[test]
fn the_scan_finds_multiline_calls_without_reading_comments_or_quoted_code() {
    let code = r###"
        tr
        (
            "multiline"
        );
        trf(/* before the string */ "hello {name}", &[("name", "player")]);
        some_macro!(crate::i18n::tr(r#"raw "quotes""#));
        tr("escaped \"quotes\" and \u{4e2d}\nnext");
        tr("continued \
            line");
        // tr("line comment");
        /* tr("block comment"); */
        let example = r#"tr("quoted code")"#;
        other_tr("not a translation");
        trf_other("not a translation either");
        let indirect = "widget label";
        tr(indirect);
    "###;
    let (mut asked, mut all) = (BTreeSet::new(), BTreeSet::new());
    strings_in(code.parse().unwrap(), &mut asked, &mut all);
    assert_eq!(
        asked,
        [
            "multiline",
            "hello {name}",
            "raw \"quotes\"",
            "escaped \"quotes\" and 中\nnext",
            "continued line",
        ]
        .into_iter()
        .map(str::to_string)
        .collect()
    );
    assert!(all.contains("widget label"));
    assert!(asked.is_subset(&all));
    assert!(!all.contains("line comment"));
    assert!(!all.contains("block comment"));
}

fn holes(s: &str) -> BTreeSet<&str> {
    s.split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name))
        .collect()
}

#[test]
fn translations_are_valid_and_coverage_is_reported() {
    let (mut asked, all) = strings();
    assert!(asked.contains("Language"), "the scan finds tr(\"…\")");
    let tables: Vec<_> = Language::ALL
        .into_iter()
        .filter(|language| *language != Language::English)
        .map(|language| {
            let table: HashMap<String, String> = serde_json::from_str(language.source())
                .unwrap_or_else(|e| panic!("lang/{}.json: {e}", language.code()));
            (language, table)
        })
        .collect();
    // Diverges from upstream: tables are sparse, using the existing English-source fallback.
    // Missing and stale entries are coverage information, not failures that force every new
    // label to edit every language. Keep existing translations; never add dummy English entries.
    // A live label passed via a widget/constant is also known once any table translates it.
    for (_, table) in &tables {
        asked.extend(table.keys().filter(|key| all.contains(*key)).cloned());
    }
    // Show the detailed lists with HORIZON_LAUNCHER_I18N_DETAILS=1 cargo test
    // --manifest-path launcher/Cargo.toml --lib i18n::tests::translations_are_valid_and_coverage_is_reported
    use std::fmt::Write as _;
    use std::io::Write as _;
    let show_details = std::env::var("HORIZON_LAUNCHER_I18N_DETAILS").as_deref() == Ok("1");
    let (mut missing_count, mut stale_count) = (0, 0);
    let mut details = String::new();
    for (language, table) in &tables {
        let missing: Vec<_> = asked.iter().filter(|s| !table.contains_key(*s)).collect();
        let stale: BTreeSet<_> = table.keys().filter(|s| !all.contains(*s)).collect();
        missing_count += missing.len();
        stale_count += stale.len();
        if show_details && (!missing.is_empty() || !stale.is_empty()) {
            writeln!(
                details,
                "lang/{}.json missing: {missing:#?}; stale: {stale:#?}",
                language.code()
            )
            .unwrap();
        }
        for (en, said) in table {
            assert_eq!(holes(en), holes(said), "{}: {en:?}", language.code());
            assert!(
                !said.trim().is_empty(),
                "{}: {en:?} is empty",
                language.code()
            );
        }
    }
    // Write directly so the single summary is visible even when libtest captures passing tests.
    let mut out = std::io::stdout().lock();
    writeln!(out, "Launcher locale coverage: {} languages, {missing_count} missing entries, {stale_count} stale entries (HORIZON_LAUNCHER_I18N_DETAILS=1 for lists).", tables.len()).unwrap();
    if show_details {
        write!(out, "{details}").unwrap();
    }
}

#[test]
fn the_system_language_is_the_first_one_the_launcher_has() {
    assert_eq!(Language::pick(["pl-PL", "en-US"]), Language::Polish);
    assert_eq!(Language::pick(["ja-JP", "en-US"]), Language::Japanese);
    assert_eq!(Language::parse("ja_JP.UTF-8"), Some(Language::Japanese));
    assert_eq!(Language::pick(["tr-TR", "en-US"]), Language::Turkish);
    assert_eq!(Language::parse("tr_TR.UTF-8"), Some(Language::Turkish));
    assert_eq!(Language::parse("pl_PL.UTF-8"), Some(Language::Polish));
    assert_eq!(Language::pick(["fr-CH", "en-US"]), Language::French);
    assert_eq!(Language::pick(["it-IT", "ja"]), Language::Italian);
    assert_eq!(Language::pick(["tlh", "ru_RU.UTF-8"]), Language::Russian);
    assert_eq!(Language::pick(["tlh", "zh-Hans-CN"]), Language::Chinese);
    assert_eq!(Language::pick(["tlh", "ja"]), Language::Japanese);
    assert_eq!(Language::pick(["de-CH", "ru_RU.UTF-8"]), Language::German);
    assert_eq!(Language::pick(["de-DE", "ja"]), Language::German);
    assert_eq!(Language::pick(["de-DE", "zh-Hans-CN"]), Language::German);
    assert_eq!(Language::pick(["es-ES", "en-US"]), Language::Spanish);
    assert_eq!(
        Language::pick(["pt-BR", "en-US"]),
        Language::PortugueseBrazil
    );
    assert_eq!(Language::pick(["ko", "it-IT"]), Language::Korean);
    assert_eq!(Language::pick(["uk-UA", "ru-RU"]), Language::Ukrainian);
    assert_eq!(Language::parse("uk_UA.UTF-8"), Some(Language::Ukrainian));
    assert_eq!(
        Language::parse("pt_BR.UTF-8"),
        Some(Language::PortugueseBrazil)
    );
    assert_eq!(Language::parse("pt-BR"), Some(Language::PortugueseBrazil));
    assert_eq!(Language::parse("pt-PT"), Some(Language::Portuguese)); // European Portuguese now has its own table
    assert_eq!(Language::parse("it_IT.UTF-8"), Some(Language::Italian));
    assert_eq!(Language::pick(["nb-NO", "en-US"]), Language::Norwegian);
    assert_eq!(Language::parse("nn_NO.UTF-8"), Some(Language::Norwegian));
    assert_eq!(Language::pick([]), Language::English);
    assert_eq!(Language::parse("FR"), Some(Language::French));
    assert_eq!(Language::parse("french"), None);
    assert_eq!(Language::parse("DE"), Some(Language::German));
    assert_eq!(Language::parse("ES"), Some(Language::Spanish));
    assert_eq!(Language::parse("german"), None);
    assert_eq!(Language::parse("ZH"), Some(Language::Chinese));
    assert_eq!(serde_json::to_string(&Language::German).unwrap(), "\"de\"");
    assert_eq!(serde_json::to_string(&Language::Chinese).unwrap(), "\"zh\"");
    assert_eq!(serde_json::to_string(&Language::Russian).unwrap(), "\"ru\"");
    assert_eq!(serde_json::to_string(&Language::Spanish).unwrap(), "\"es\"");
    assert_eq!(
        serde_json::to_string(&Language::PortugueseBrazil).unwrap(),
        "\"pt-br\""
    );
}

#[test]
fn a_missing_string_shows_in_english() {
    assert_eq!(tr_in(Language::Polish, "Settings"), "Ustawienia");
    assert_eq!(tr_in(Language::Japanese, "Settings"), "設定");
    assert_eq!(tr_in(Language::Turkish, "Settings"), "Ayarlar");
    assert_eq!(tr_in(Language::French, "Settings"), "Paramètres");
    assert_eq!(tr_in(Language::Russian, "Settings"), "Настройки");
    assert_eq!(tr_in(Language::German, "Settings"), "Einstellungen");
    assert_eq!(tr_in(Language::Chinese, "Settings"), "设置");
    assert_eq!(tr_in(Language::Spanish, "Settings"), "Ajustes");
    assert_eq!(tr_in(Language::Ukrainian, "Settings"), "Налаштування");
    assert_eq!(tr_in(Language::English, "Settings"), "Settings");
    assert_eq!(tr_in(Language::French, "No such string"), "No such string");
    assert_eq!(
        tr_in(Language::PortugueseBrazil, "Settings"),
        "Configurações"
    );
}

#[test]
fn polish_entries_are_valid_and_keep_placeholders() {
    let table: HashMap<String, String> = serde_json::from_str(Language::Polish.source()).unwrap();
    for (en, said) in &table {
        assert!(!said.trim().is_empty(), "empty Polish string: {en:?}");
        assert_eq!(holes(en), holes(said), "Polish: {en:?}");
    }
}

#[test]
fn chinese_translations_are_complete() {
    // Issue #21716: the Chinese launcher showed half-sentences and English
    // fallbacks throughout Settings. Unlike the other tables, which stay
    // sparse by design, the Chinese table must cover every string the
    // launcher asks for directly, with a real translation. The strings
    // below are the same in every language: numbers with units, brand and
    // edition names, key names and pure placeholder formats.
    const INVARIANT: &[&str] = &[
        "10 GB",
        "100 GB",
        "25 GB",
        "50 GB",
        "Ctrl K",
        "Esc",
        "Horizon",
        "Horizon SMP",
        "Iris",
        "Java Edition",
        "MangoHud",
        "Minecraft {version}",
        "Nightly",
        "OptiFine",
        "Rust Edition",
        "Rust {rust}",
        "SMP",
        "WebAssembly",
        "{count} MB",
        "{tps} TPS",
        "{value}%",
    ];
    let (asked, _) = strings();
    let table: HashMap<String, String> = serde_json::from_str(Language::Chinese.source()).unwrap();
    let incomplete: Vec<&String> = asked
        .iter()
        .filter(|en| match table.get(*en) {
            None => true,
            Some(said) => {
                said.trim().is_empty() || (said == *en && !INVARIANT.contains(&en.as_str()))
            }
        })
        .collect();
    assert!(
        incomplete.is_empty(),
        "zh.json is missing {} launcher strings (add them in launcher/lang/zh.json): {incomplete:#?}",
        incomplete.len()
    );
    for (en, said) in &table {
        assert_eq!(holes(en), holes(said), "Chinese: {en:?}");
    }
}

#[test]
fn chinese_settings_shell_strings_are_translated() {
    // Strings that reach `tr` indirectly through constants (the Settings
    // sections list, the effects list, the theme cards and the settings
    // search index) are not in the direct scan above. The screenshots in
    // issue #21716 show exactly these in English, so pin them here.
    let indirect = [
        "General",
        "Accounts",
        "Data & privacy",
        "Search settings",
        "Each theme remembers the accent you pick under it.",
        "Glow",
        "Gradients",
        "Shine on hover",
        "A soft light in the accent under Play, chosen tabs and lifted cards.",
        "Two-tone fills on Play and the chosen tab. Off, they are one flat colour.",
        "A pass of light across Play when the pointer arrives.",
        "Smoother on older computers: a simpler sky and blur, and resizing the window stays smooth.",
        "Theme, accent colour, glass, blur and Home's background go back to how Horizon ships.",
        "Accent",
        "Effects",
        "Telemetry",
        "Credits",
        "Disk space",
        "Cache",
        "Skin",
        "The pixel sunset",
        "A warm dawn",
        "Neon on pure black",
        "Light through deep water",
        "Falling leaves at dusk",
        "Petals on a pink evening",
        "Northern lights",
        "Blocky hills under square clouds",
        "Snow on the spruce woods",
        "Polar night and frost",
        "The launcher's first sky",
    ];
    for en in indirect {
        let said = tr_in(Language::Chinese, en);
        assert_ne!(said, en, "zh.json still shows English for {en:?}");
        assert!(!said.trim().is_empty(), "zh.json entry for {en:?} is empty");
        assert_eq!(holes(en), holes(said), "Chinese: {en:?}");
    }
}

#[test]
fn the_english_source_catalog_covers_every_string_the_code_asks_for() {
    // `lang/en.json` is the source file Crowdin translates the launcher from
    // (docs/translations.md): the identity catalog of every string the code can
    // ask for, direct `tr` calls plus catalog keys that appear as literals.
    let (mut want, all) = strings();
    for language in Language::ALL
        .into_iter()
        .filter(|language| *language != Language::English)
    {
        let table: HashMap<String, String> = serde_json::from_str(language.source()).unwrap();
        want.extend(table.keys().filter(|key| all.contains(*key)).cloned());
    }
    let source =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/en.json"))
            .expect("lang/en.json: the English source catalog");
    let en: HashMap<String, String> = serde_json::from_str(&source).unwrap();
    for (key, said) in &en {
        assert_eq!(key, said, "en.json is the identity catalog: {key:?}");
    }
    let have: BTreeSet<String> = en.into_keys().collect();
    assert_eq!(
        have,
        want,
        "lang/en.json must hold exactly the strings the code asks for; missing: {:?}; stale: {:?}",
        want.difference(&have).collect::<Vec<_>>(),
        have.difference(&want).collect::<Vec<_>>()
    );
}
