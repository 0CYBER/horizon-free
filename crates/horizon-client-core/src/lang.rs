//! Languages (ClientLanguage / LanguageManager): `lang/<code>.json` from the
//! resource root and enabled packs layered over `en_us`, the language list
//! from `pack.mcmeta` `language` sections, and a process-wide current
//! language used by every screen.
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, LazyLock, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageInfo {
    pub code: String,
    pub name: String,
    pub region: String,
    pub bidirectional: bool,
}
impl LanguageInfo {
    /// LanguageInfo.toComponent: "Name (Region)".
    pub fn label(&self) -> String {
        format!("{} ({})", self.name, self.region)
    }
}
#[derive(Clone, Default)]
pub struct Language {
    pub code: String,
    /// `LanguageInfo.bidirectional`: text without a strong character reads
    /// right to left (`ClientLanguage.defaultRightToLeft`).
    bidirectional: bool,
    map: HashMap<String, String>,
}
pub const DEFAULT: &str = "en_us";

static CURRENT: RwLock<Option<Arc<Language>>> = RwLock::new(None);
/// Per-mod runtime translation entries: mod id -> language code -> (key -> value).
/// Mods apply in `BTreeMap` key (id) order.
type ModEntries = BTreeMap<String, HashMap<String, HashMap<String, String>>>;

#[derive(Default)]
struct ModOverlay {
    entries: ModEntries,
    /// Pack values shadowed by mod entries in the currently published `CURRENT` language:
    /// `Some(pack_value)` if the pack defined the key, `None` if the pack did not.
    shadowed: HashMap<String, Option<String>>,
}

static MOD_OVERLAY: LazyLock<Mutex<ModOverlay>> = LazyLock::new(Default::default);
/// A language that only the calling thread sees, and the keys it was asked for and did not have
/// (`scoped`).
struct Scope {
    language: Arc<Language>,
    missed: Vec<String>,
}
thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}
/// The current language's `bidirectional`, read for every drawn string.
static BIDIRECTIONAL: AtomicBool = AtomicBool::new(false);
/// Counts the languages set (`set`): another count is another language, so text looked up
/// before it may read otherwise.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
thread_local! {
    /// Counts the scopes this thread entered and left (`scoped`), which no other thread sees.
    static SCOPE_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// Which language text looks up in now, on this thread, as a count that changes whenever that
/// can: both counts only grow, so their sum changes when either does.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed) + SCOPE_GENERATION.get()
}
fn scope_changed() {
    SCOPE_GENERATION.set(SCOPE_GENERATION.get() + 1);
}

/// A source of resource files: the prepared root plus packs, highest priority last.
pub trait ResourceSource {
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// Whether `path` is there, without reading it where the source can tell.
    fn exists(&self, path: &str) -> bool {
        self.read(path).is_some()
    }
    /// The namespaces under `assets/` (resource packs may add their own).
    fn namespaces(&self) -> Vec<String> {
        vec!["minecraft".into()]
    }
}
/// The bundled file a language reads, and whether it drops `ß`: a regional variant reads its
/// language's file (Swiss German writes "ss" for "ß", as vanilla's de_ch does).
fn bundled_code(code: &str) -> (&str, bool) {
    match code {
        "ko" => ("ko_kr", false),
        "hr" => ("hr_hr", false),
        "de_at" => ("de_de", false),
        "de_ch" => ("de_de", true),
        "fr_ca" | "fr_ch" => ("fr_fr", false),
        "es_ar" | "es_cl" | "es_ec" | "es_mx" | "es_uy" | "es_ve" => ("es_es", false),
        code => (code, false),
    }
}

/// Lang files crates above the engine ship (`horizon_hooks::lang`), each a list of
/// (code, JSON) pairs. The game's entry installs them once, before any language loads.
static CRATE_FILES: std::sync::OnceLock<&'static [&'static [(&'static str, &'static str)]]> =
    std::sync::OnceLock::new();

/// Installs the crates' lang files (`horizon_hooks::lang::engine::all()`). Only the first call
/// counts.
pub fn install_crate_files(files: &'static [&'static [(&'static str, &'static str)]]) {
    let _ = CRATE_FILES.set(files);
}

/// The crates' entries for language `code` (through [`bundled_code`]'s variants) that the
/// engine's own `horizon` file for it doesn't have: on a key both have, the engine wins.
fn read_crate_files(files: &[&[(&str, &str)]], code: &str, map: &mut HashMap<String, String>) {
    if files.is_empty() {
        return;
    }
    let (file, swiss) = bundled_code(code);
    let mut own = HashMap::new();
    if let Some(bytes) = Bundled.read(&format!("assets/horizon/lang/{code}.json")) {
        read_lang_file(&bytes, &mut own);
    }
    for (c, json) in files.iter().flat_map(|f| f.iter()) {
        if *c != file {
            continue;
        }
        let mut theirs = HashMap::new();
        if swiss {
            read_lang_file(json.replace('ß', "ss").as_bytes(), &mut theirs);
        } else {
            read_lang_file(json.as_bytes(), &mut theirs);
        }
        for (key, value) in theirs {
            if !own.contains_key(&key) {
                map.insert(key, value);
            }
        }
    }
}

/// Horizon's own strings, compiled in so they need no prepared resources.
struct Bundled;
impl ResourceSource for Bundled {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        let code = path
            .strip_prefix("assets/horizon/lang/")?
            .strip_suffix(".json")?;
        let (file, swiss) = bundled_code(code);
        macro_rules! bundled {
            ($($code:literal),+ $(,)?) => {
                match file {
                    $($code => include_str!(concat!(
                        "../../horizon-client/assets/horizon/lang/", $code, ".json"
                    )),)+
                    _ => return None,
                }
            };
        }
        let body = bundled!(
            "af_za", "ar_sa", "az_az", "ba_ru", "be_by", "bg_bg", "br_fr", "bs_ba", "ca_es",
            "cs_cz", "cv_cu", "cy_gb", "da_dk", "de_de", "el_gr", "en_us", "eo_uy", "es_es",
            "et_ee", "eu_es", "fa_ir", "fi_fi", "fil_ph", "fo_fo", "fr_fr", "fur_it", "fy_nl",
            "ga_ie", "gd_gb", "gl_es", "haw_us", "he_il", "hi_in", "hr_hr", "hu_hu", "hy_am",
            "id_id", "ig_ng", "is_is", "it_it", "ja_jp", "ka_ge", "kk_kz", "kn_in", "ko_kr",
            "ky_kg", "la_la", "lb_lu", "li_li", "lmo", "lo_la", "lt_lt", "lv_lv", "mk_mk", "mn_mn",
            "ms_my", "mt_mt", "nl_nl", "no_no", "oc_fr", "pl_pl", "pt_br", "pt_pt", "ro_ro",
            "ru_ru", "sah_sah", "se_no", "sk_sk", "sl_si", "so_so", "sq_al", "sr_cs", "sr_sp",
            "sv_se", "szl", "ta_in", "th_th", "tr_tr", "tt_ru", "uk_ua", "ur_pk", "uz_uz",
            "vec_it", "vi_vn", "yi_de", "yo_ng", "zh_cn",
        );
        if swiss {
            return Some(body.replace('ß', "ss").into_bytes());
        }
        Some(body.as_bytes().to_vec())
    }
    fn namespaces(&self) -> Vec<String> {
        vec!["horizon".into()]
    }
}
impl ResourceSource for horizon_assets::resource_source::ResourceSource {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.read(path).ok()
    }
    fn exists(&self, path: &str) -> bool {
        self.contains(path)
    }
    fn namespaces(&self) -> Vec<String> {
        self.namespaces("assets")
    }
}
impl ResourceSource for std::path::PathBuf {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.join(path)).ok()
    }
    fn exists(&self, path: &str) -> bool {
        self.join(path).is_file()
    }
    fn namespaces(&self) -> Vec<String> {
        std::fs::read_dir(self.join("assets"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .collect()
    }
}

/// DeprecatedTranslationsInfo.applyToMap: drop removed keys, then move each
/// renamed key's text to its new key (a missing old key removes the new one).
pub fn apply_deprecated(map: &mut HashMap<String, String>, json: &[u8]) {
    let Ok(info) = serde_json::from_slice::<serde_json::Value>(json) else {
        return;
    };
    for key in info["removed"].as_array().into_iter().flatten() {
        if let Some(k) = key.as_str() {
            map.remove(k);
        }
    }
    for (from, to) in info["renamed"].as_object().into_iter().flatten() {
        let Some(to) = to.as_str() else { continue };
        match map.remove(from) {
            Some(value) => {
                map.insert(to.to_owned(), value);
            }
            None => {
                map.remove(to);
            }
        }
    }
}

/// `Language.loadFromJson` for one `lang/<code>.json`: its entries go into `map` in file order.
/// A file that is plain JSON reads as before; any other goes through Gson's lenient reader
/// (`#`, `//` and `/* */` comments, unquoted or single-quoted names and values, raw control
/// characters in strings, `=` or `=>` and `;`), which vanilla reads lang files with (expected
/// from `Language.loadFromJson`, Gson). A file that is not JSON even so adds nothing; a value
/// that is not a string, number or boolean (`GsonHelper.convertToString`) ends the file there.
///
/// Each value then goes through [`supported_formats`], as vanilla's does.
pub fn read_lang_file(bytes: &[u8], map: &mut HashMap<String, String>) {
    use horizon_world::datafix::json::{Json, parse_lenient};
    if let Ok(entries) = serde_json::from_slice::<HashMap<String, String>>(bytes) {
        map.extend(
            entries
                .into_iter()
                .map(|(key, value)| (key, supported_formats(value))),
        );
        return;
    }
    let text = String::from_utf8_lossy(bytes);
    // Gson's JsonReader skips a leading byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let Some(Json::Obj(entries)) = parse_lenient(&utf16) else {
        return;
    };
    for (key, value) in entries {
        let value = match value {
            Json::Str(s) => String::from_utf16_lossy(&s),
            Json::Num(n) => n,
            Json::Bool(b) => b.to_string(),
            Json::Null | Json::Arr(_) | Json::Obj(_) => break,
        };
        map.insert(String::from_utf16_lossy(&key), supported_formats(value));
    }
}

/// Merge `lang/<code>.json` layers in priority order (bottom first) through [`read_lang_file`],
/// returning a strict JSON object with the merged key-value pairs.
pub fn merge_lang_file(layers: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut strings = HashMap::new();
    for layer in layers {
        read_lang_file(layer, &mut strings);
    }
    let map: serde_json::Map<String, serde_json::Value> = strings
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();
    serde_json::to_vec(&serde_json::Value::Object(map)).ok()
}

/// `Language.UNSUPPORTED_FORMAT_PATTERN` (`%(\d+\$)?[\d.]*[df]`) replaced with `%$1s`, which
/// `Language.loadFromJson` runs on every value it loads: the game's text formatter only takes
/// `%s`, so a lang file's `%d`, `%5d`, `%.2f` become `%s` and `%1$d` becomes `%1$s`. Matches
/// don't overlap and the scan goes on after each one, as `Matcher.replaceAll` does (`%%d` is
/// `%%s`); `\d` is ASCII in Java.
pub fn supported_formats(text: String) -> String {
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        from + bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        // `(\d+\$)?`, greedy: taken when digits end in `$`. Without it, `[\d.]*` would stop on
        // that `$`, which isn't `[df]`, so leaving the group out can't match either.
        let after_digits = digits(i + 1);
        let index = (after_digits > i + 1 && bytes.get(after_digits) == Some(&b'$'))
            .then(|| i + 1..after_digits + 1);
        let mut end = index.as_ref().map_or(i + 1, |r| r.end);
        end += bytes[end..]
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b'.')
            .count();
        if !matches!(bytes.get(end), Some(b'd' | b'f')) {
            i += 1;
            continue;
        }
        let out = out.get_or_insert_with(|| String::with_capacity(text.len()));
        out.push_str(&text[copied..i]);
        out.push('%');
        if let Some(index) = index {
            out.push_str(&text[index]);
        }
        out.push('s');
        copied = end + 1;
        i = end + 1;
    }
    match out {
        Some(mut out) => {
            out.push_str(&text[copied..]);
            out
        }
        None => text,
    }
}

impl Language {
    /// A language holding only `entries` (key, template), as `code`: the part of the current
    /// language a text needs, carried where no language is loaded.
    pub fn of(code: &str, entries: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            code: code.to_owned(),
            bidirectional: false,
            map: entries.into_iter().collect(),
        }
    }
    /// ClientLanguage.loadFrom: en_us first, then the selected language, each
    /// from every namespace and every source in priority order (later sources
    /// override).
    pub fn load(sources: &[&dyn ResourceSource], code: &str) -> Self {
        let crate_files = CRATE_FILES.get().copied().unwrap_or_default();
        Self::load_with(sources, code, crate_files)
    }
    /// English (`en_us`) strings from `sources`, loaded with the same rules as [`Self::load`].
    pub fn english(sources: &[&dyn ResourceSource]) -> HashMap<String, String> {
        Self::load(sources, DEFAULT).map
    }

    /// [`Language::load`] with these crates' lang files.
    fn load_with(
        sources: &[&dyn ResourceSource],
        code: &str,
        crate_files: &[&[(&str, &str)]],
    ) -> Self {
        let mut map = HashMap::new();
        let mut codes = vec![DEFAULT];
        if code != DEFAULT {
            codes.push(code);
        }
        // Horizon's own strings first, so a pack or the prepared root can still
        // override them. Vanilla has no key for "Controller vibration".
        let bundled = Bundled;
        let mut all: Vec<&dyn ResourceSource> = vec![&bundled];
        all.extend_from_slice(sources);
        let sources = all.as_slice();
        let namespaces: std::collections::BTreeSet<String> =
            sources.iter().flat_map(|s| s.namespaces()).collect();
        for c in codes {
            for namespace in &namespaces {
                for (i, source) in sources.iter().enumerate() {
                    if let Some(bytes) = source.read(&format!("assets/{namespace}/lang/{c}.json")) {
                        read_lang_file(&bytes, &mut map);
                    }
                    // The crates' text right after the engine's own (`Bundled`, the first source).
                    if i == 0 && namespace == "horizon" {
                        read_crate_files(crate_files, c, &mut map);
                    }
                }
            }
        }
        // DeprecatedTranslationsInfo.loadFromDefaultResource().applyToMap: the
        // game's own deprecated.json, not a resource pack's.
        if let Some(bytes) = sources
            .iter()
            .find_map(|s| s.read("assets/minecraft/lang/deprecated.json"))
        {
            apply_deprecated(&mut map, &bytes);
        }
        let bidirectional = available(sources)
            .iter()
            .any(|info| info.code == code && info.bidirectional);
        Self {
            code: code.to_owned(),
            bidirectional,
            map,
        }
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }
    /// The resolved map, for `horizon_protocol::text::plain`: a server's
    /// components carry keys, and the network layer resolves them with this.
    pub fn map(&self) -> &HashMap<String, String> {
        &self.map
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Languages declared by `pack.mcmeta` files (the vanilla asset root first).
pub fn available(sources: &[&dyn ResourceSource]) -> Vec<LanguageInfo> {
    let mut found: BTreeMap<String, LanguageInfo> = BTreeMap::new();
    found.insert(
        DEFAULT.into(),
        LanguageInfo {
            code: DEFAULT.into(),
            name: "English".into(),
            region: "US".into(),
            bidirectional: false,
        },
    );
    for source in sources {
        for path in ["assets/pack.mcmeta", "pack.mcmeta"] {
            let Some(bytes) = source.read(path) else {
                continue;
            };
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            for (code, info) in value["language"].as_object().into_iter().flatten() {
                // Only languages whose file exists somewhere are selectable.
                let file = format!("assets/minecraft/lang/{code}.json");
                if code != DEFAULT && !sources.iter().any(|s| s.exists(&file)) {
                    continue;
                }
                found.insert(
                    code.clone(),
                    LanguageInfo {
                        code: code.clone(),
                        name: info["name"].as_str().unwrap_or(code).to_owned(),
                        region: info["region"].as_str().unwrap_or("").to_owned(),
                        bidirectional: info["bidirectional"].as_bool().unwrap_or(false),
                    },
                );
            }
        }
    }
    found.into_values().collect()
}

#[cfg(any(test, feature = "test-language-publication"))]
struct IsolatedPublication {
    language: Arc<Language>,
    shadowed: HashMap<String, Option<String>>,
}

#[cfg(any(test, feature = "test-language-publication"))]
thread_local! {
    static PUBLICATION: RefCell<Option<IsolatedPublication>> = const { RefCell::new(None) };
}

/// Isolate language reload publication on this fixture thread, including nested scopes.
/// Unlike `scoped`, subsequent `set` calls replace the visible language.
#[cfg(any(test, feature = "test-language-publication"))]
pub fn isolate_publication(language: Language) -> impl Drop {
    struct Restore(
        Option<IsolatedPublication>,
        std::marker::PhantomData<std::rc::Rc<()>>,
    );
    impl Drop for Restore {
        fn drop(&mut self) {
            PUBLICATION.with(|slot| *slot.borrow_mut() = self.0.take());
            scope_changed();
        }
    }
    let previous = PUBLICATION.with(|slot| {
        slot.replace(Some(IsolatedPublication {
            language: Arc::new(language),
            shadowed: HashMap::new(),
        }))
    });
    scope_changed();
    Restore(previous, std::marker::PhantomData)
}

#[cfg(all(test, feature = "test-language-publication"))]
#[test]
fn isolated_reload_publications_are_mutable_nested_and_thread_local() {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    std::thread::scope(|scope| {
        for value in ["first", "second"] {
            let barrier = barrier.clone();
            scope.spawn(move || {
                let _outer = isolate_publication(Language::of("en_us", []));
                set(Language::of(
                    "en_us",
                    [("fixture.key".into(), value.into())],
                ));
                barrier.wait();
                assert_eq!(get("fixture.key"), value);
                {
                    let _inner = isolate_publication(Language::of("en_us", []));
                    set(Language::of(
                        "en_us",
                        [("fixture.key".into(), "nested".into())],
                    ));
                    assert_eq!(get("fixture.key"), "nested");
                }
                assert_eq!(get("fixture.key"), value);
            });
        }
    });
}

fn apply_mod_entries(
    language: &mut Language,
    entries: &ModEntries,
    shadowed: &mut HashMap<String, Option<String>>,
) {
    let mut codes = vec![DEFAULT];
    if language.code != DEFAULT {
        codes.push(language.code.as_str());
    }
    for c in codes {
        for langs in entries.values() {
            if let Some(mod_map) = langs.get(c) {
                for (key, value) in mod_map {
                    shadowed
                        .entry(key.clone())
                        .or_insert_with(|| language.map.get(key).cloned());
                    language.map.insert(key.clone(), value.clone());
                }
            }
        }
    }
}

fn reapply_onto(
    existing: &Language,
    entries: &ModEntries,
    shadowed: &mut HashMap<String, Option<String>>,
) -> Language {
    let mut language = existing.clone();
    for (key, original) in shadowed.drain() {
        match original {
            Some(value) => {
                language.map.insert(key, value);
            }
            None => {
                language.map.remove(&key);
            }
        }
    }
    apply_mod_entries(&mut language, entries, shadowed);
    language
}

fn republish_with_overlay(overlay: &mut ModOverlay) {
    #[cfg(any(test, feature = "test-language-publication"))]
    let handled = PUBLICATION.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(isolated) = slot.as_mut() else {
            return false;
        };
        let language = reapply_onto(&isolated.language, &overlay.entries, &mut isolated.shadowed);
        isolated.language = Arc::new(language);
        true
    });
    #[cfg(any(test, feature = "test-language-publication"))]
    if handled {
        scope_changed();
        return;
    }
    let mut current = CURRENT.write().unwrap_or_else(|e| e.into_inner());
    let Some(existing) = current.as_ref() else {
        overlay.shadowed.clear();
        return;
    };
    let language = reapply_onto(existing, &overlay.entries, &mut overlay.shadowed);
    *current = Some(Arc::new(language));
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn active_code() -> Option<String> {
    #[cfg(any(test, feature = "test-language-publication"))]
    if let Some(code) =
        PUBLICATION.with(|slot| slot.borrow().as_ref().map(|p| p.language.code.clone()))
    {
        return Some(code);
    }
    CURRENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|l| l.code.clone())
}

/// Replaces `mod_id`'s runtime translation entries for language `code`. An empty slice drops
/// `mod_id`'s entries for `code`. Re-applies over the currently published language when `code`
/// can affect it (`en_us` or the active language).
pub fn set_mod_entries(mod_id: &str, code: &str, entries: &[(String, String)]) {
    let mut overlay = MOD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner());
    if entries.is_empty() {
        let removed = if let Some(langs) = overlay.entries.get_mut(mod_id) {
            let had = langs.remove(code).is_some();
            if langs.is_empty() {
                overlay.entries.remove(mod_id);
            }
            had
        } else {
            false
        };
        if !removed {
            return;
        }
    } else {
        let map: HashMap<String, String> = entries
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        overlay
            .entries
            .entry(mod_id.to_owned())
            .or_default()
            .insert(code.to_owned(), map);
    }
    let affects_current = active_code().is_some_and(|c| code == DEFAULT || c == code);
    if affects_current {
        republish_with_overlay(&mut overlay);
    }
}

/// Removes all runtime translation entries registered by `mod_id`, restoring any shadowed pack
/// values in the currently published language.
pub fn clear_mod_entries(mod_id: &str) {
    let mut overlay = MOD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(removed) = overlay.entries.remove(mod_id) else {
        return;
    };
    let affects_current =
        active_code().is_some_and(|c| removed.contains_key(DEFAULT) || removed.contains_key(&c));
    if affects_current {
        republish_with_overlay(&mut overlay);
    }
}

pub fn set(mut language: Language) {
    #[cfg(any(test, feature = "test-language-publication"))]
    let mut language = match PUBLICATION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            let overlay = MOD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner());
            let mut shadowed = HashMap::new();
            apply_mod_entries(&mut language, &overlay.entries, &mut shadowed);
            *slot = Some(IsolatedPublication {
                language: Arc::new(language),
                shadowed,
            });
            None
        } else {
            Some(language)
        }
    }) {
        Some(language) => language,
        None => {
            scope_changed();
            return;
        }
    };
    let mut overlay = MOD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner());
    let overlay = &mut *overlay;
    overlay.shadowed.clear();
    apply_mod_entries(&mut language, &overlay.entries, &mut overlay.shadowed);
    BIDIRECTIONAL.store(language.bidirectional, Ordering::Relaxed);
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(language));
    GENERATION.fetch_add(1, Ordering::Relaxed);
}
pub fn current() -> Option<Arc<Language>> {
    if let Some(language) = SCOPE.with(|s| s.borrow().as_ref().map(|s| s.language.clone())) {
        return Some(language);
    }
    #[cfg(any(test, feature = "test-language-publication"))]
    if let Some(language) =
        PUBLICATION.with(|slot| slot.borrow().as_ref().map(|p| p.language.clone()))
    {
        return Some(language);
    }
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}
/// Runs `f` with `language` as the current language of this thread only, and returns what it
/// returned with the keys `get` and `get_or` looked up and `language` did not have, in the order
/// asked and without repeats. Nothing is set process-wide, so a test can draw a screen in another
/// language while the tests beside it read theirs. Scopes nest: the inner one wins, and the outer
/// one's misses do not include the inner one's. For tests: `bidirectional` stays the process-wide
/// language's.
pub fn scoped<R>(language: Language, f: impl FnOnce() -> R) -> (R, Vec<String>) {
    /// Puts the outer scope back, also when `f` panics.
    struct Restore(Option<Scope>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPE.with(|s| *s.borrow_mut() = self.0.take());
            scope_changed();
        }
    }
    let outer = SCOPE.with(|s| {
        s.borrow_mut().replace(Scope {
            language: Arc::new(language),
            missed: Vec::new(),
        })
    });
    let _restore = Restore(outer);
    scope_changed();
    let result = f();
    let missed = SCOPE.with(|s| {
        s.borrow_mut()
            .as_mut()
            .map(|s| std::mem::take(&mut s.missed))
    });
    (result, missed.unwrap_or_default())
}

/// Run `f` with a shared language active on this thread, without cloning its table.
pub fn scoped_arc<R>(language: Arc<Language>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Scope>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPE.with(|s| *s.borrow_mut() = self.0.take());
            scope_changed();
        }
    }
    let outer = SCOPE.with(|s| {
        s.borrow_mut().replace(Scope {
            language,
            missed: Vec::new(),
        })
    });
    let _restore = Restore(outer);
    scope_changed();
    f()
}
/// `key` was asked for in a `scoped` language that has no text for it.
fn missed(key: &str) {
    SCOPE.with(|s| {
        if let Some(scope) = s.borrow_mut().as_mut()
            && !scope.missed.iter().any(|m| m == key)
        {
            scope.missed.push(key.to_owned());
        }
    });
}
/// `ClientLanguage.defaultRightToLeft` of the current language.
pub fn bidirectional() -> bool {
    #[cfg(any(test, feature = "test-language-publication"))]
    if let Some(bidirectional) =
        PUBLICATION.with(|slot| slot.borrow().as_ref().map(|p| p.language.bidirectional))
    {
        return bidirectional;
    }
    BIDIRECTIONAL.load(Ordering::Relaxed)
}
pub fn code() -> String {
    current().map_or_else(|| DEFAULT.to_owned(), |l| l.code.clone())
}
/// Language.getOrDefault: the translation, or the key itself.
pub fn get(key: &str) -> String {
    current()
        .and_then(|l| l.get(key).map(str::to_owned))
        .unwrap_or_else(|| {
            missed(key);
            key.to_owned()
        })
}
/// The translation, or `fallback` when the key is missing.
pub fn get_or(key: &str, fallback: &str) -> String {
    current()
        .and_then(|l| l.get(key).map(str::to_owned))
        .unwrap_or_else(|| {
            missed(key);
            fallback.to_owned()
        })
}
pub fn has(key: &str) -> bool {
    current().is_some_and(|l| l.get(key).is_some())
}
/// I18n.get with plain string arguments.
pub fn tr(key: &str, args: &[&dyn std::fmt::Display]) -> String {
    crate::text::Text::tr(key, args).plain()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "lang_tests.rs"]
mod shared_source_tests;
