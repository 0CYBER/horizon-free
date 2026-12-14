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
        let path = format!("assets/horizon/lang/{file}.json");
        let body = match path.as_str() {
            "assets/horizon/lang/en_us.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/en_us.json")
            }
            "assets/horizon/lang/zh_cn.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/zh_cn.json")
            }
            "assets/horizon/lang/ru_ru.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ru_ru.json")
            }
            "assets/horizon/lang/pl_pl.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/pl_pl.json")
            }
            "assets/horizon/lang/uk_ua.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/uk_ua.json")
            }
            "assets/horizon/lang/hi_in.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/hi_in.json")
            }
            "assets/horizon/lang/id_id.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/id_id.json")
            }
            "assets/horizon/lang/tr_tr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/tr_tr.json")
            }
            "assets/horizon/lang/ko_kr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ko_kr.json")
            }
            "assets/horizon/lang/hr_hr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/hr_hr.json")
            }
            "assets/horizon/lang/pt_pt.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/pt_pt.json")
            }
            "assets/horizon/lang/ur_pk.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ur_pk.json")
            }
            "assets/horizon/lang/fa_ir.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fa_ir.json")
            }
            "assets/horizon/lang/he_il.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/he_il.json")
            }
            "assets/horizon/lang/hu_hu.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/hu_hu.json")
            }
            "assets/horizon/lang/ro_ro.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ro_ro.json")
            }
            "assets/horizon/lang/da_dk.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/da_dk.json")
            }
            "assets/horizon/lang/fi_fi.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fi_fi.json")
            }
            "assets/horizon/lang/no_no.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/no_no.json")
            }
            "assets/horizon/lang/bg_bg.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/bg_bg.json")
            }
            "assets/horizon/lang/sk_sk.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sk_sk.json")
            }
            "assets/horizon/lang/lt_lt.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/lt_lt.json")
            }
            "assets/horizon/lang/it_it.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/it_it.json")
            }
            "assets/horizon/lang/nl_nl.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/nl_nl.json")
            }
            "assets/horizon/lang/vi_vn.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/vi_vn.json")
            }
            "assets/horizon/lang/th_th.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/th_th.json")
            }
            "assets/horizon/lang/ja_jp.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ja_jp.json")
            }
            "assets/horizon/lang/ar_sa.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ar_sa.json")
            }
            "assets/horizon/lang/pt_br.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/pt_br.json")
            }
            "assets/horizon/lang/cs_cz.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/cs_cz.json")
            }
            "assets/horizon/lang/sv_se.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sv_se.json")
            }
            "assets/horizon/lang/el_gr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/el_gr.json")
            }
            "assets/horizon/lang/ca_es.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ca_es.json")
            }
            "assets/horizon/lang/et_ee.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/et_ee.json")
            }
            "assets/horizon/lang/lv_lv.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/lv_lv.json")
            }
            "assets/horizon/lang/sl_si.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sl_si.json")
            }
            "assets/horizon/lang/sr_cs.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sr_cs.json")
            }
            "assets/horizon/lang/is_is.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/is_is.json")
            }
            "assets/horizon/lang/af_za.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/af_za.json")
            }
            "assets/horizon/lang/ms_my.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ms_my.json")
            }
            "assets/horizon/lang/be_by.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/be_by.json")
            }
            "assets/horizon/lang/sr_sp.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sr_sp.json")
            }
            "assets/horizon/lang/az_az.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/az_az.json")
            }
            "assets/horizon/lang/uz_uz.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/uz_uz.json")
            }
            "assets/horizon/lang/kk_kz.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/kk_kz.json")
            }
            "assets/horizon/lang/ka_ge.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ka_ge.json")
            }
            "assets/horizon/lang/hy_am.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/hy_am.json")
            }
            "assets/horizon/lang/bs_ba.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/bs_ba.json")
            }
            "assets/horizon/lang/mk_mk.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/mk_mk.json")
            }
            "assets/horizon/lang/sq_al.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sq_al.json")
            }
            "assets/horizon/lang/cy_gb.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/cy_gb.json")
            }
            "assets/horizon/lang/ga_ie.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ga_ie.json")
            }
            "assets/horizon/lang/eu_es.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/eu_es.json")
            }
            "assets/horizon/lang/gl_es.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/gl_es.json")
            }
            "assets/horizon/lang/fil_ph.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fil_ph.json")
            }
            "assets/horizon/lang/ta_in.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ta_in.json")
            }
            "assets/horizon/lang/mn_mn.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/mn_mn.json")
            }
            "assets/horizon/lang/lo_la.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/lo_la.json")
            }
            "assets/horizon/lang/so_so.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/so_so.json")
            }
            "assets/horizon/lang/fy_nl.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fy_nl.json")
            }
            "assets/horizon/lang/gd_gb.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/gd_gb.json")
            }
            "assets/horizon/lang/lb_lu.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/lb_lu.json")
            }
            "assets/horizon/lang/ky_kg.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ky_kg.json")
            }
            "assets/horizon/lang/kn_in.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/kn_in.json")
            }
            "assets/horizon/lang/mt_mt.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/mt_mt.json")
            }
            "assets/horizon/lang/eo_uy.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/eo_uy.json")
            }
            "assets/horizon/lang/haw_us.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/haw_us.json")
            }
            "assets/horizon/lang/ig_ng.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ig_ng.json")
            }
            "assets/horizon/lang/la_la.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/la_la.json")
            }
            "assets/horizon/lang/tt_ru.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/tt_ru.json")
            }
            "assets/horizon/lang/yi_de.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/yi_de.json")
            }
            "assets/horizon/lang/yo_ng.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/yo_ng.json")
            }
            "assets/horizon/lang/ba_ru.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/ba_ru.json")
            }
            "assets/horizon/lang/br_fr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/br_fr.json")
            }
            "assets/horizon/lang/cv_cu.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/cv_cu.json")
            }
            "assets/horizon/lang/fo_fo.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fo_fo.json")
            }
            "assets/horizon/lang/fur_it.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fur_it.json")
            }
            "assets/horizon/lang/li_li.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/li_li.json")
            }
            "assets/horizon/lang/lmo.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/lmo.json")
            }
            "assets/horizon/lang/oc_fr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/oc_fr.json")
            }
            "assets/horizon/lang/sah_sah.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/sah_sah.json")
            }
            "assets/horizon/lang/se_no.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/se_no.json")
            }
            "assets/horizon/lang/szl.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/szl.json")
            }
            "assets/horizon/lang/vec_it.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/vec_it.json")
            }
            "assets/horizon/lang/de_de.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/de_de.json")
            }
            "assets/horizon/lang/fr_fr.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/fr_fr.json")
            }
            "assets/horizon/lang/es_es.json" => {
                include_str!("../../horizon-client/assets/horizon/lang/es_es.json")
            }
            _ => return None,
        };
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
mod tests {
    use super::*;
    struct Mem(HashMap<String, Vec<u8>>);
    impl ResourceSource for Mem {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.0.get(path).cloned()
        }
    }
    #[test]
    fn bundled_horizon_strings_follow_the_language() {
        // No prepared resources at all: the namespace is compiled in.
        let empty = Mem(HashMap::new());
        let en = Language::load(&[&empty], "en_us");
        assert_eq!(en.get("horizon.options.controller"), Some("Controller"));
        let ru = Language::load(&[&empty], "ru_ru");
        assert_eq!(ru.get("horizon.options.controller"), Some("Геймпад"));
        // A key ru_ru.json lacks is no gap on screen: `load` layers en_us under every
        // language, so it shows the English (#12714). `tools/lang_coverage.py` lists them.
        assert_eq!(en.get("horizon.pages.mods"), Some("Mods"));
        assert_eq!(ru.get("horizon.pages.mods"), Some("Моды"));
        let zh = Language::load(&[&empty], "zh_cn");
        assert_eq!(zh.get("horizon.options.controller"), Some("手柄"));
        assert_eq!(zh.get("horizon.pages.mods"), Some("模组"));
        assert_eq!(zh.get("Preset"), Some("预设"));
        assert_eq!(zh.get("%s chunks"), Some("%s 个区块"));
        // Not every bundle is complete: the en_us layer is in every map, so a
        // missing key falls back to English (no bundle exists for xx_xx).
        assert_eq!(zh.get("LOD Distance"), Some("LOD 距离"));
        let xx = Language::load(&[&empty], "xx_xx");
        assert_eq!(xx.get("horizon.mods.not_built"), Some(" (Not built)"));
        let pl = Language::load(&[&empty], "pl_pl");
        assert_eq!(pl.get("horizon.options.controller"), Some("Kontroler"));
        assert_eq!(pl.get("horizon.options.vibration"), Some("Wibracje"));
        let uk = Language::load(&[&empty], "uk_ua");
        assert_eq!(
            uk.get("horizon.options.on_screen_keyboard"),
            Some("Екранна клавіатура")
        );
        let tr = Language::load(&[&empty], "tr_tr");
        assert_eq!(tr.get("horizon.options.controller"), Some("Kontrolcü"));
        let es = Language::load(&[&empty], "es_es");
        assert_eq!(es.get("horizon.options.controller"), Some("Mando"));
        // German and French, and their regional variants on the same file
        // (Swiss German without "ß").
        let de = Language::load(&[&empty], "de_de");
        assert_eq!(de.get("horizon.osk.close"), Some("Schließen"));
        let fr = Language::load(&[&empty], "fr_fr");
        assert_eq!(fr.get("horizon.osk.close"), Some("Fermer"));
        for (code, base) in [("de_at", &de), ("fr_ca", &fr), ("fr_ch", &fr)] {
            let variant = Language::load(&[&empty], code);
            assert_eq!(variant.map(), base.map(), "{code}");
        }
        let de_ch = Language::load(&[&empty], "de_ch");
        assert_eq!(de_ch.get("horizon.osk.close"), Some("Schliessen"));
        assert!(de_ch.map().values().all(|v| !v.contains('ß')));
        assert_eq!(de_ch.len(), de.len());
        let es_ve = Language::load(&[&empty], "es_ve");
        assert_eq!(
            es_ve.get("horizon.options.on_screen_keyboard"),
            Some("Teclado en pantalla")
        );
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
        assert_eq!(de.get("horizon.osk.close"), Some("Schließen"));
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
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../horizon-client/assets/horizon/lang")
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
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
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
        let en: HashMap<String, String> = serde_json::from_str(
            &std::fs::read_to_string(bundled_dir().join("en_us.json")).unwrap(),
        )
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
        let en: HashMap<String, String> = serde_json::from_str(
            &std::fs::read_to_string(bundled_dir().join("en_us.json")).unwrap(),
        )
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
                    br#"{"language":{"fr_fr":{"name":"French"},"de_de":{"name":"German"}}}"#
                        .to_vec()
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
}

#[cfg(test)]
mod shared_source_tests {
    use super::*;
    #[test]
    fn selected_language_and_english_fallback_read_resolved_resources() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        let source = ResourceSource::indexed(std::collections::BTreeMap::from([
            (
                "assets/reader/lang/en_us.json".into(),
                Resource::bytes(
                    br#"{"reader.hello":"Hello","reader.only":"English fallback"}"#.to_vec(),
                ),
            ),
            (
                "assets/reader/lang/fr_fr.json".into(),
                Resource::bytes(br#"{"reader.hello":"Bonjour"}"#.to_vec()),
            ),
            (
                "assets/mod_fixture/lang/fr_fr.json".into(),
                Resource::bytes(br#"{"mod_fixture.menu":"Mod layer"}"#.to_vec()),
            ),
        ]));
        let language = Language::load(&[&source], "fr_fr");
        assert_eq!(language.map["reader.hello"], "Bonjour");
        assert_eq!(language.map["reader.only"], "English fallback");
        assert_eq!(language.map["mod_fixture.menu"], "Mod layer");
    }

    #[test]
    fn mod_entries_lie_over_the_packs_and_come_off_again() {
        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                clear_mod_entries("mod_a");
                clear_mod_entries("mod_b");
            }
        }
        let _cleanup = Cleanup;
        let _isolated = isolate_publication(Language::of("en_us", []));

        // Publish an English pack language first.
        set(Language::of(
            "en_us",
            [
                ("pack.shared".into(), "Pack EN".into()),
                ("pack.only".into(), "Untouched EN".into()),
            ],
        ));
        assert_eq!(get("pack.shared"), "Pack EN");
        assert!(!has("mod.only"));

        // Mod A overlays a pack key and adds a new key in en_us + fr_fr.
        let gen_before = generation();
        set_mod_entries(
            "mod_a",
            "en_us",
            &[
                ("pack.shared".into(), "Mod A EN".into()),
                ("mod.only".into(), "Mod A Only EN".into()),
                ("mod.fallback".into(), "Fallback EN".into()),
            ],
        );
        assert!(generation() > gen_before);
        assert_eq!(get("pack.shared"), "Mod A EN");
        assert_eq!(get("pack.only"), "Untouched EN");
        assert!(has("mod.only"));
        assert_eq!(get("mod.only"), "Mod A Only EN");

        set_mod_entries(
            "mod_a",
            "fr_fr",
            &[
                ("pack.shared".into(), "Mod A FR".into()),
                ("mod.only".into(), "Mod A Only FR".into()),
            ],
        );
        // Active language is still en_us, so fr_fr doesn't override it.
        assert_eq!(get("pack.shared"), "Mod A EN");

        // Mod B sorts after Mod A, so its en_us entry wins over Mod A's en_us entry.
        set_mod_entries(
            "mod_b",
            "en_us",
            &[("pack.shared".into(), "Mod B EN".into())],
        );
        assert_eq!(get("pack.shared"), "Mod B EN");

        // Resource reload (re-publishing en_us) preserves mod overlays.
        set(Language::of(
            "en_us",
            [
                ("pack.shared".into(), "Pack EN Reloaded".into()),
                ("pack.only".into(), "Untouched EN".into()),
            ],
        ));
        assert_eq!(get("pack.shared"), "Mod B EN");
        assert_eq!(get("mod.only"), "Mod A Only EN");

        // Language switch to fr_fr applies en_us fallback, then fr_fr on top.
        set(Language::of(
            "fr_fr",
            [("pack.shared".into(), "Pack FR".into())],
        ));
        assert_eq!(get("pack.shared"), "Mod A FR");
        assert_eq!(get("mod.only"), "Mod A Only FR");
        assert_eq!(get("mod.fallback"), "Fallback EN");

        // Passing an empty list drops Mod A's fr_fr entries; en_us fallback takes over.
        set_mod_entries("mod_a", "fr_fr", &[]);
        assert_eq!(get("pack.shared"), "Mod B EN");
        assert_eq!(get("mod.only"), "Mod A Only EN");

        // Language switch back to en_us still has Mod A and Mod B.
        set(Language::of(
            "en_us",
            [("pack.shared".into(), "Pack EN Reloaded".into())],
        ));
        assert_eq!(get("pack.shared"), "Mod B EN");

        // Clearing Mod B restores Mod A's value.
        clear_mod_entries("mod_b");
        assert_eq!(get("pack.shared"), "Mod A EN");

        // Clearing Mod A restores the pack value and removes mod-only keys.
        clear_mod_entries("mod_a");
        assert_eq!(get("pack.shared"), "Pack EN Reloaded");
        assert!(!has("mod.only"));
        assert_eq!(get("mod.only"), "mod.only");
    }
}
