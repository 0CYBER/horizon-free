#!/usr/bin/env python3
"""Write Crowdin's export into the game's lang files and the review record (docs/translations.md).

Crowdin is where Horizon's own text is translated and proofread; this script is the bridge between
its export and the two things a reviewer cares about: the lang file the game reads, and
`tools/lang_review/game/`, the record of what a person who speaks the language checked.

Called by `.github/workflows/crowdin.yml` with two exports of the same project:

    python3 tools/crowdin_import.py --translations l10n/game --approved l10n/game-approved

`--translations` holds every translation in the project, `--approved` the same languages carrying
only proofread strings (`export_only_approved`, `.github/crowdin-approved.yml`). A key is recorded
as reviewed exactly when the approved export has it with the text this run wrote: that is the rule
docs/translations.md states, and it is why an edit a translator makes without a proofread takes the
mark off again by itself.

Crowdin checks neither the key set nor the placeholders against the English text, so both are done
here: a translation the game cannot format, or whose `%s`/`%1$s` fields differ, is dropped and
reported, and so is one with a control character (`lang_coverage.stray_controls`), and one that is
the English sentence itself (Crowdin fills an untranslated string with its source unless the export skips it).
Either way the language keeps the text it had. An export that is not a flat map of key to text, is
larger than MAX_EXPORT_BYTES or holds a string longer than MAX_TEXT_CHARS fails the run, naming the
language, before anything is written. So does an export folder that does not exist, holds a file
that is not a `<locale>.json` export, or (for `--approved`) names a language `--translations`
does not: a partial export must never look like proofreads withdrawn in bulk (a language the
approved folder omits withdraws its marks only within `withdrawal_cap`). A lang file that exists but
does not parse fails the run too, rather than being overwritten from an empty reading of it, and
the writes themselves are staged beside their targets and renamed into place only once every one
of them is ready.

`--scope launcher` runs the same sync over the launcher catalog (`launcher/lang`, source
`en.json`, record `tools/lang_review/launcher`), with the launcher's `{hole}` rules instead
of the game's `%s` rules; the workflow runs both scopes.

`--stage` is the other direction, once: it copies the lang files into the staging folder under the
names Crowdin's export uses, so the first `upload translations` seeds the project with the strings the
repository already has instead of an empty folder.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile
from pathlib import Path

try:  # imported as `tools.crowdin_import` by the tests, run as a script by the workflow
    from tools import lang_coverage
except ModuleNotFoundError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import lang_coverage

ROOT = Path(__file__).resolve().parents[1]
LANG = ROOT / "crates/horizon-client/assets/horizon/lang"
REVIEW = ROOT / "tools/lang_review/game"

# The game's lang code (vanilla's: `fr_fr`, `zh_cn`, `lmo`) and the Crowdin locale that holds it,
# as Crowdin names it in `%locale_with_underscore%` (`de-DE` renders as `de_DE`) — the name it writes
# into the staging folder, and the name this file's lang file carries. The bare language id comes
# second as a fallback (`de`), and a language Crowdin renames without its region still resolves
# through its language subtag when only one code claims that subtag; `pt` and `sr` do not, so their
# two codes are named exactly.
LOCALES: dict[str, tuple[str, ...]] = {
    "af_za": ("af-ZA", "af"),
    "ar_sa": ("ar-SA", "ar"),
    "az_az": ("az-AZ", "az"),
    "ba_ru": ("ba-RU", "ba"),
    "be_by": ("be-BY", "be"),
    "bg_bg": ("bg-BG", "bg"),
    "br_fr": ("br-FR",),
    "bs_ba": ("bs-BA", "bs"),
    "ca_es": ("ca-ES", "ca"),
    "cs_cz": ("cs-CZ", "cs"),
    "cv_cu": ("cv-CU", "cv"),
    "cy_gb": ("cy-GB", "cy"),
    "da_dk": ("da-DK", "da"),
    "de_de": ("de-DE", "de"),
    "el_gr": ("el-GR", "el"),
    "eo_uy": ("eo-UY", "eo"),
    "es_es": ("es-ES", "es"),
    "et_ee": ("et-EE", "et"),
    "eu_es": ("eu-ES", "eu"),
    "fa_ir": ("fa-IR", "fa"),
    "fi_fi": ("fi-FI", "fi"),
    "fil_ph": ("fil-PH", "fil"),
    "fo_fo": ("fo-FO", "fo"),
    "fr_fr": ("fr-FR", "fr"),
    "fur_it": ("fur-IT",),
    "fy_nl": ("fy-NL",),
    "ga_ie": ("ga-IE", "ga"),
    "gd_gb": ("gd-GB", "gd"),
    "gl_es": ("gl-ES", "gl"),
    "haw_us": ("haw-US", "haw"),
    "he_il": ("he-IL", "he"),
    "hi_in": ("hi-IN", "hi"),
    "hr_hr": ("hr-HR", "hr"),
    "hu_hu": ("hu-HU", "hu"),
    "hy_am": ("hy-AM", "hy"),
    "id_id": ("id-ID", "id"),
    "ig_ng": ("ig-NG", "ig"),
    "is_is": ("is-IS", "is"),
    "it_it": ("it-IT", "it"),
    "ja_jp": ("ja-JP", "ja"),
    "ka_ge": ("ka-GE", "ka"),
    "kk_kz": ("kk-KZ", "kk"),
    "kn_in": ("kn-IN", "kn"),
    "ko_kr": ("ko-KR", "ko"),
    "ky_kg": ("ky-KG", "ky"),
    "la_la": ("la-LA", "la"),
    "lb_lu": ("lb-LU", "lb"),
    "li_li": ("li-LI", "li"),
    "lo_la": ("lo-LA", "lo"),
    "lt_lt": ("lt-LT", "lt"),
    "lv_lv": ("lv-LV", "lv"),
    "mk_mk": ("mk-MK", "mk"),
    "mn_mn": ("mn-MN", "mn"),
    "ms_my": ("ms-MY", "ms"),
    "mt_mt": ("mt-MT", "mt"),
    "nl_nl": ("nl-NL", "nl"),
    "no_no": ("no-NO", "no", "nb", "nb-NO"),
    "oc_fr": ("oc-FR", "oc"),
    "pl_pl": ("pl-PL", "pl"),
    "pt_br": ("pt-BR",),
    "pt_pt": ("pt-PT",),
    "ro_ro": ("ro-RO", "ro"),
    "ru_ru": ("ru-RU", "ru"),
    "sah_sah": ("sah-SAH", "sah"),
    "se_no": ("se-NO", "se"),
    "sk_sk": ("sk-SK", "sk"),
    "sl_si": ("sl-SI", "sl"),
    "so_so": ("so-SO", "so"),
    "sq_al": ("sq-AL", "sq"),
    "sr_cs": ("sr-CS",),
    "sr_sp": ("sr-SP", "sr"),
    "sv_se": ("sv-SE",),
    "ta_in": ("ta-IN", "ta"),
    "th_th": ("th-TH", "th"),
    "tr_tr": ("tr-TR", "tr"),
    "tt_ru": ("tt-RU", "tt"),
    "uk_ua": ("uk-UA", "uk"),
    "ur_pk": ("ur-PK", "ur"),
    "uz_uz": ("uz-UZ", "uz"),
    "vec_it": ("vec-IT", "vec"),
    "vi_vn": ("vi-VN", "vi"),
    "yi_de": ("yi-DE", "yi"),
    "yo_ng": ("yo-NG", "yo"),
    "zh_cn": ("zh-CN",),
    "zh_tw": ("zh-TW",),
}

# Vanilla names these, Crowdin has no such language: the file stays hand-kept and the sync leaves it
# alone. A lang file that is in neither table is an error, so a new language cannot go unnoticed.
NOT_IN_CROWDIN = {
    "lmo": "Lombard is not one of Crowdin's languages",
    "szl": "Silesian is not one of Crowdin's languages",
}
# The launcher's codes (launcher/lang/<code>.json: fr, pt-br, zh) and the Crowdin locale
# that holds each, as in LOCALES above. Nearly all are the game's locale for the bare language;
# pt is European Portuguese, pt-br Brazilian, sr the Serbian the game file sr_sp holds,
# and zu (Zulu) exists only here -- the game has no zu_za. en needs no entry: en.json is
# the source, not a translation. lmo/szl stay hand-kept (NOT_IN_CROWDIN).
LAUNCHER_LOCALES: dict[str, tuple[str, ...]] = {
    "af": ("af-ZA", "af"),
    "ar": ("ar-SA", "ar"),
    "az": ("az-AZ", "az"),
    "ba": ("ba-RU", "ba"),
    "be": ("be-BY", "be"),
    "bg": ("bg-BG", "bg"),
    "br": ("br-FR",),
    "bs": ("bs-BA", "bs"),
    "ca": ("ca-ES", "ca"),
    "cs": ("cs-CZ", "cs"),
    "cv": ("cv-CU", "cv"),
    "cy": ("cy-GB", "cy"),
    "da": ("da-DK", "da"),
    "de": ("de-DE", "de"),
    "el": ("el-GR", "el"),
    "eo": ("eo-UY", "eo"),
    "es": ("es-ES", "es"),
    "et": ("et-EE", "et"),
    "eu": ("eu-ES", "eu"),
    "fa": ("fa-IR", "fa"),
    "fi": ("fi-FI", "fi"),
    "fil": ("fil-PH", "fil"),
    "fo": ("fo-FO", "fo"),
    "fr": ("fr-FR", "fr"),
    "fur": ("fur-IT",),
    "fy": ("fy-NL",),
    "ga": ("ga-IE", "ga"),
    "gd": ("gd-GB", "gd"),
    "gl": ("gl-ES", "gl"),
    "haw": ("haw-US", "haw"),
    "he": ("he-IL", "he"),
    "hi": ("hi-IN", "hi"),
    "hr": ("hr-HR", "hr"),
    "hu": ("hu-HU", "hu"),
    "hy": ("hy-AM", "hy"),
    "id": ("id-ID", "id"),
    "ig": ("ig-NG", "ig"),
    "is": ("is-IS", "is"),
    "it": ("it-IT", "it"),
    "ja": ("ja-JP", "ja"),
    "ka": ("ka-GE", "ka"),
    "kk": ("kk-KZ", "kk"),
    "kn": ("kn-IN", "kn"),
    "ko": ("ko-KR", "ko"),
    "ky": ("ky-KG", "ky"),
    "la": ("la-LA", "la"),
    "lb": ("lb-LU", "lb"),
    "li": ("li-LI", "li"),
    "lo": ("lo-LA", "lo"),
    "lt": ("lt-LT", "lt"),
    "lv": ("lv-LV", "lv"),
    "mk": ("mk-MK", "mk"),
    "mn": ("mn-MN", "mn"),
    "ms": ("ms-MY", "ms"),
    "mt": ("mt-MT", "mt"),
    "nl": ("nl-NL", "nl"),
    "no": ("no-NO", "no", "nb", "nb-NO"),
    "oc": ("oc-FR", "oc"),
    "pl": ("pl-PL", "pl"),
    "pt": ("pt-PT",),
    "pt-br": ("pt-BR",),
    "ro": ("ro-RO", "ro"),
    "ru": ("ru-RU", "ru"),
    "sah": ("sah-SAH", "sah"),
    "se": ("se-NO", "se"),
    "sk": ("sk-SK", "sk"),
    "sl": ("sl-SI", "sl"),
    "so": ("so-SO", "so"),
    "sq": ("sq-AL", "sq"),
    "sr": ("sr-SP", "sr"),
    "sv": ("sv-SE",),
    "ta": ("ta-IN", "ta"),
    "th": ("th-TH", "th"),
    "tr": ("tr-TR", "tr"),
    "tt": ("tt-RU", "tt"),
    "uk": ("uk-UA", "uk"),
    "ur": ("ur-PK", "ur"),
    "uz": ("uz-UZ", "uz"),
    "vec": ("vec-IT", "vec"),
    "vi": ("vi-VN", "vi"),
    "yi": ("yi-DE", "yi"),
    "yo": ("yo-NG", "yo"),
    "zh": ("zh-CN",),
    "zu": ("zu-ZA", "zu"),
}

# Crowdin exports every project language for every file. Pirate English (en-PT)
# has no Horizon game or launcher catalog yet. Keep its translations and
# approvals in Crowdin until that catalog exists; never import it as European
# Portuguese.
PROJECT_ONLY_EXPORTS = frozenset({"en-pt"})

# The project also has both Serbian variants for the game's sr_cs/sr_sp, and
# Traditional Chinese (zh-TW) for the game's zh_tw. The launcher has one sr
# catalog (sr_sp's text) and no Traditional Chinese catalog yet, so sr_cs and
# zh_TW are skipped there (and never imported as Simplified Chinese).
LAUNCHER_EXCLUDED_EXPORTS = PROJECT_ONLY_EXPORTS | {"sr-cs", "zh-tw"}

GAME_ENGLISH = "en_us.json"
LAUNCHER_ENGLISH = "en.json"
LAUNCHER_LANG = ROOT / "launcher/lang"
LAUNCHER_REVIEW = ROOT / "tools/lang_review/launcher"


def key(locale: str) -> str:
    """Crowdin's way of writing a locale (`pt_BR`, `sv-SE`, `de`) in one lookup form."""
    return locale.strip().replace("_", "-").lower()


def index(locales: dict[str, tuple[str, ...]] | None = None) -> dict[str, str]:
    """Every accepted Crowdin locale, in `key()` form, to the game's code.

    A bare language subtag is accepted when only one code claims it: Crowdin names many languages
    without a region (`de`, `uk`) and `%locale_with_underscore%` may still render one with it
    (`de_DE`, `uk_UA`), so `language()` falls back to the subtag as well.
    """
    table: dict[str, str] = {}
    subtags: dict[str, set[str]] = {}
    for code, names in (LOCALES if locales is None else locales).items():
        for locale in names:
            table[key(locale)] = code
            subtags.setdefault(key(locale).split("-")[0], set()).add(code)
    for subtag, codes in subtags.items():
        # English variants must never resolve to a non-English catalog.
        if len(codes) == 1 and subtag not in table and subtag != "en":
            table[subtag] = next(iter(codes))
    return table


def language(locale: str, table: dict[str, str]) -> str | None:
    """The game's code for an exported filename, or None when the table does not name it."""
    exact = key(locale)
    if exact in table:
        return table[exact]
    # A regional Chinese locale may use a different script, so do not guess
    # that an unknown variant is the Simplified Chinese catalog.
    if exact.startswith("zh-"):
        return None
    # `uk_UA` for a language the table holds as `uk`: the subtag is only in the table when one code
    # claims it, so an ambiguous one (`pt`, `sr` without a region) stays unnamed.
    return table.get(exact.split("-")[0])


def newline_of(path: Path) -> str:
    """The newline the file is checked out with, so a write keeps it (`cargo fmt` never touches these)."""
    try:
        return "\r\n" if b"\r\n" in path.read_bytes() else "\n"
    except OSError:
        return "\n"


def render(entries: dict[str, str], newline: str) -> str:
    """One `"key": "value"` entry per line and two spaces of indentation, as the lang files are kept."""
    body = ",\n".join(
        f"  {json.dumps(name, ensure_ascii=False)}: {json.dumps(text, ensure_ascii=False)}"
        for name, text in entries.items())
    return "{" + newline + body.replace("\n", newline) + newline + "}" + newline


# The largest export file and the longest string the import takes. Today's largest lang file is
# about 145 KB and its longest string 369 characters; anything near these bounds is a broken or
# hostile export, not a translation, and the run fails before it writes anything.
MAX_EXPORT_BYTES = 4 * 1024 * 1024
MAX_TEXT_CHARS = 4096


# The deepest `[`/`{` nesting an export may have. Crowdin's export is a flat map of key to text, so
# anything past this is not a translation but input the parser should never descend into; the import
# refuses it itself, as `json` only refused it while its stack ran out (Python 3.14 and later do not).
MAX_NESTING = 64


class ExportError(Exception):
    """An export the import cannot trust: the run stops with exit code 1, writing nothing."""

    def __init__(self, code: str, path: Path, problem: str):
        super().__init__(f"{code} ({path.parent.name}/{path.name}): {problem}")


class InventoryError(ExportError):
    """An input the import cannot trust as a whole: an export folder that is missing, holds an
    unexpected file or names a language the other folder does not, or a lang file that exists
    but does not parse. Like ExportError, the run stops writing nothing."""

    def __init__(self, problem: str):
        Exception.__init__(self, problem)


def unique_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    """A JSON object whose keys do not repeat: of two equal keys, which text wins is a guess."""
    entries = dict(pairs)
    if len(entries) != len(pairs):
        raise ValueError("a key repeats")
    return entries


def deepest_nesting(body: str) -> int:
    """How deeply `[` and `{` nest in `body`, a bracket inside a string not counted."""
    deepest = depth = 0
    quoted = escaped = False
    for character in body:
        if quoted:
            if escaped:
                escaped = False
            elif character == "\\":
                escaped = True
            elif character == '"':
                quoted = False
        elif character == '"':
            quoted = True
        elif character in "[{":
            depth += 1
            deepest = max(deepest, depth)
        elif character in "]}":
            depth -= 1
    return deepest


def read_export(code: str, path: Path, wanted: set[str]) -> dict[str, str]:
    """One exported language, kept to the keys in `wanted` (the English file's), or ExportError:
    larger than MAX_EXPORT_BYTES (it reads no more than that), not a flat map of key to text, a key
    that repeats, a string too long or holding a lone surrogate. Its layout is Crowdin's to choose;
    an empty file or `[]` is a language with nothing exported."""
    try:
        with path.open("rb") as file:
            data = file.read(MAX_EXPORT_BYTES + 1)
        if len(data) > MAX_EXPORT_BYTES:
            raise ExportError(code, path, f"more than the {MAX_EXPORT_BYTES} bytes an export may have")
        body = data.decode("utf-8-sig")
    except (OSError, UnicodeDecodeError) as error:
        raise ExportError(code, path, f"cannot read: {error}") from None
    del data
    if not body.strip():
        return {}
    if deepest_nesting(body) > MAX_NESTING:
        raise ExportError(code, path, "not JSON: nested too deep")
    try:
        entries = json.loads(body, object_pairs_hook=unique_keys)
    except ValueError as error:  # JSONDecodeError is one
        raise ExportError(code, path, f"not JSON: {error}") from None
    except RecursionError:  # an interpreter that descends into the nesting before this check can see it
        raise ExportError(code, path, "not JSON: nested too deep") from None
    if entries == []:
        return {}  # Crowdin writes an empty object as `[]`, as PHP does
    if not isinstance(entries, dict) or not all(
            isinstance(name, str) and isinstance(text, str) for name, text in entries.items()):
        raise ExportError(code, path, "not a flat map of key to text")
    for name, text in entries.items():
        if len(text) > MAX_TEXT_CHARS:
            raise ExportError(code, path, f"{name} is {len(text)} characters, more than the "
                                          f"{MAX_TEXT_CHARS} a string may have")
        try:
            (name + text).encode("utf-8")
        except UnicodeEncodeError:
            raise ExportError(code, path, f"{name!r} holds a lone surrogate (\\ud800)") from None
    return {name: text for name, text in entries.items() if name in wanted}


def inventory(folder: Path, table: dict[str, str],
              excluded: frozenset[str] = frozenset()) -> dict[str, Path]:
    """The export files in `folder` by the game's code, or InventoryError when the folder does not
    exist, holds anything but `<locale>.json` files (`fr_FR.JSON`, a `.json.bak`: a `*.json` glob
    would silently skip both), a file names no language the table knows, or two files name the
    same one. A missing folder is never an empty export: read as one, a `--approved` path that
    was never downloaded would withdraw every proofread mark."""
    if not folder.is_dir():
        raise InventoryError(f"{folder}: export folder does not exist; nothing was downloaded "
                             "there, or the path is wrong")
    found: dict[str, Path] = {}
    unmapped, twice, unexpected = [], [], []
    try:
        paths = sorted(folder.iterdir())
    except OSError as error:  # exists, but cannot be listed: as untrustworthy as missing
        raise InventoryError(f"{folder}: cannot list the export folder: {error}") from None
    for path in paths:
        if not path.is_file() or path.suffix != ".json":
            unexpected.append(f"{folder.name}/{path.name}")
            continue
        if key(path.stem) in excluded:
            print(f"{folder.name}/{path.name}: no local catalog in this scope; skipped", file=sys.stderr)
            continue
        code = language(path.stem, table)
        if code is None:
            unmapped.append(f"{folder.name}/{path.name}")
        elif code in found:
            twice.append(f"{found[code].name} and {path.name} are both {code}")
        else:
            found[code] = path
    problems = []
    if unexpected:
        problems.append(f"not a Crowdin export file: {', '.join(unexpected)} — an export folder "
                        "holds one <locale>.json per language and nothing else")
    if unmapped:
        problems.append(f"not a Crowdin language this table knows: {', '.join(unmapped)} — add it "
                        "to LOCALES in tools/crowdin_import.py and run again")
    if twice:
        problems.append(f"{folder.name}: {'; '.join(twice)}")
    if problems:
        raise InventoryError("\n".join(problems))
    return found


def acceptable_launcher(english: str, text: str) -> bool:
    """A launcher translation the launcher can fill in: the same {holes} as the English
    sentence (the launcher's trf), and no control character its English text does not
    carry (lang_coverage.stray_controls, as launcher_rows checks). The game's %s rules
    do not apply: launcher strings format {name}, never % fields."""
    return (lang_coverage.holes(english) == lang_coverage.holes(text)
            and not lang_coverage.stray_controls(english, text))


def acceptable(name: str, english: str, text: str, plain: set[str]) -> bool:
    """A translation the game can format with the English text's arguments, that keeps the
    formatting codes, line breaks, length and characters the English text allows
    (`lang_coverage.formats_like`, `text_problem`)."""
    return (lang_coverage.formats_like(name, english, text, plain)
            and lang_coverage.text_problem(english, text) is None)


def merge(existing: dict[str, str], incoming: dict[str, str],
          order: list[str]) -> tuple[dict[str, str], list[str], int]:
    """The file's new text: the order it is in today, then new keys in the English file's order.

    A key English no longer has keeps its text: `lang_coverage.py` reports it as stale and a
    reviewer still wants the sentence. Returns the entries, the added keys and how many texts
    changed.
    """
    merged: dict[str, str] = {}
    changed = 0
    for name, text in existing.items():
        if name in incoming:
            changed += incoming[name] != text
            merged[name] = incoming[name]
        else:
            merged[name] = text
    added = [name for name in order if name in incoming and name not in merged]
    for name in added:
        merged[name] = incoming[name]
    return merged, added, changed


def read_keys(path: Path) -> list[str]:
    """The keys the sync recorded in one language last run. A missing file is a first sync and
    means none; a file that exists but cannot be read, does not parse or is not a list of keys
    is InventoryError — read as none, it would leave every withdrawn approval's mark in place."""
    if not os.path.lexists(path):
        return []
    try:
        keys = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError, RecursionError) as error:
        raise InventoryError(f"{path}: cannot read the sync record: {error}; "
                             "refusing to guess which marks it owns") from None
    if not isinstance(keys, list) or not all(isinstance(key, str) for key in keys):
        raise InventoryError(f"{path}: the sync record is not a list of keys; "
                             "refusing to guess which marks it owns")
    return keys


def keys_bytes(keys: list[str]) -> bytes | None:
    """The recorded proofread keys, or None for no file at all when there are none."""
    if not keys:
        return None
    return (json.dumps(keys, ensure_ascii=False, indent=2) + "\n").encode("utf-8")


def record_bytes(entries: dict[str, str], order: list[str]) -> bytes | None:
    """The record in the lang file's order, one entry per line; None (no file) when nothing is
    checked."""
    ordered = {name: entries[name] for name in order if name in entries}
    if not ordered:
        return None
    return (json.dumps(ordered, ensure_ascii=False, indent=2) + "\n").encode("utf-8")


def write_all(writes: list[tuple[Path, bytes | None]]) -> None:
    """Every planned write (None deletes the file), staged as a temp file beside its target and
    renamed into place with `os.replace` only once all of them are staged: a failure while
    staging — a full disk, a folder that cannot be created — leaves the tree as it was instead
    of half-synced, and no reader ever sees a lang file mid-write. A failure while committing
    (a replace, or a deletion after the replaces) restores every target already changed from
    the bytes it had, so that cannot leave a half-synced tree either."""
    staged: list[tuple[Path, Path]] = []
    changed: list[Path] = []
    originals: dict[Path, tuple[bytes, int] | None] = {}
    try:
        for path, data in writes:
            if data is None:
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            handle, name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.",
                                            suffix=".tmp")
            temporary = Path(name)
            staged.append((temporary, path))
            with os.fdopen(handle, "wb") as file:
                file.write(data)
            # mkstemp makes the temp file owner-only; the file it replaces keeps its own mode.
            os.chmod(temporary, path.stat().st_mode & 0o777 if path.exists() else 0o644)
        # What each target holds now, before the first change, so a later failure can put it
        # back. These are lang files and records, small enough to hold.
        for path, _ in writes:
            if path not in originals:
                originals[path] = ((path.read_bytes(), path.stat().st_mode & 0o777)
                                   if path.is_file() else None)
        for temporary, path in staged:
            os.replace(temporary, path)
            changed.append(path)
        for path, data in writes:
            if data is None and path.exists():
                path.unlink()
                changed.append(path)
    except BaseException:
        for path in reversed(changed):
            try:
                original = originals[path]
                if original is None:
                    path.unlink(missing_ok=True)
                else:
                    data, mode = original
                    path.parent.mkdir(parents=True, exist_ok=True)
                    handle, name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.",
                                                    suffix=".tmp")
                    temporary = Path(name)
                    try:
                        with os.fdopen(handle, "wb") as file:
                            file.write(data)
                        os.chmod(temporary, mode)
                        os.replace(temporary, path)
                    finally:
                        temporary.unlink(missing_ok=True)
            except OSError:
                pass  # best effort: the failure that brought us here is the one reported
        raise
    finally:
        for temporary, _ in staged:
            temporary.unlink(missing_ok=True)


def existing_entries(target: Path) -> dict[str, str]:
    """The entries of a lang file that is already there. A file that does not exist yet is a
    language with nothing written; a file that exists but does not parse is InventoryError —
    read through `.entries` alone it looks empty, and the sync would overwrite it, losing every
    hand-kept key the export does not carry."""
    if not os.path.lexists(target):
        return {}
    current = lang_coverage.LangFile(target)
    if current.problem:
        raise InventoryError(f"{target}: {current.problem}; refusing to overwrite it")
    return current.entries


def sync_language(code: str, exported: dict[str, str], proofread: dict[str, str] | None,
                  lang: Path, review: Path, english: dict[str, str], write: bool,
                  launcher: bool = False) -> dict:
    """One language: its exported text into `lang/<code>.json`, its proofread keys into the record.
    `proofread` is None when Crowdin exported no approved file for it."""
    row, writes = plan_language(code, exported, proofread, lang, review, english,
                                launcher=launcher)
    if write:
        write_all(writes)
    return row


def plan_language(code: str, exported: dict[str, str], proofread: dict[str, str] | None,
                  lang: Path, review: Path, english: dict[str, str],
                  launcher: bool = False) -> tuple[dict, list[tuple[Path, bytes | None]]]:
    """One language worked out without writing: its row, and the writes `write_all` would make.
    `sync` plans every language before writing any of them."""
    target = lang / f"{code}.json"
    existing = existing_entries(target)
    incoming: dict[str, str] = {}
    dropped: list[str] = []
    plain = set() if launcher else lang_coverage.unformattable()
    for name, text in exported.items():
        if not text.strip() or name not in english:
            continue  # a blank value is a gap, and a key English lost is not this file's to write
        if not (acceptable_launcher(english[name], text) if launcher
                else acceptable(name, english[name], text, plain)):
            dropped.append(name)
        elif text == english[name] and existing.get(name) != text:
            # Crowdin fills an untranslated string with its English source unless the export skips
            # them (`skip_untranslated_strings`); writing that would replace a translation with
            # English, so it stays out. A language whose word really is the English one keeps it,
            # because its file already holds that text.
            dropped.append(name)
        else:
            incoming[name] = text
    merged, added, changed = merge(existing, incoming, list(english))

    checked: list[str] = []
    if proofread is not None:
        checked = [name for name in merged if proofread.get(name) == merged[name]]

    record = review / f"{code}.json"
    state = review.parent / ("crowdin-launcher" if launcher else "crowdin") / f"{code}.json"
    ours = set(read_keys(state))
    try:
        before = lang_coverage.reviewed(record)
    except ValueError as error:  # a record that exists but does not parse, as a lang file above
        raise InventoryError(f"{error}; refusing to overwrite it") from None
    # The record is rewritten for the keys the sync wrote last time, so a withdrawn approval
    # takes its mark back, and left alone for every entry a person put there by hand.
    kept = {name: text for name, text in before.items()
            if name not in ours and merged.get(name) == text}
    kept.update({name: merged[name] for name in checked})
    # Bytes, not text: `write_text` would translate the "\n" of a CRLF file into a second "\r".
    writes = [(target, render(merged, newline_of(target)).encode("utf-8")),
              (record, record_bytes(kept, list(merged))),
              (state, keys_bytes(checked))]
    row = {
        "code": code,
        "keys": len(existing),
        "written": len(merged),
        "new": len(added),
        "changed": changed,
        "checked": len(checked),
        "kept": sum(1 for name in before if name not in ours),
        "dropped": dropped,
        "recorded": len(ours),
        "withdrawn": sorted(ours - set(checked)),
    }
    return row, writes


# The most review marks one run may take back in a language, of those the sync recorded: this many,
# or this share of them, whichever is more. A partial approved export would otherwise withdraw marks
# in bulk; more than this needs `--allow-withdrawals`, which only a run by hand can pass.
MIN_WITHDRAWALS = 3
WITHDRAWAL_SHARE = 0.10


def withdrawal_cap(recorded: int) -> int:
    return max(MIN_WITHDRAWALS, int(recorded * WITHDRAWAL_SHARE))


class WithdrawalError(InventoryError):
    """A run that would take back more review marks than `withdrawal_cap` allows."""


def sync(translations: Path, approved: Path, lang: Path = LANG, review: Path = REVIEW,
         write: bool = True, allow_withdrawals: bool = False,
         launcher: bool = False) -> list[dict]:
    """Every exported language under `translations`. Both folders must exist and are mapped, every
    export read and checked, and every language worked out before the first one is written: a
    broken export (ExportError), a proofread language the translations export does not carry, or
    one that would take back more marks than `withdrawal_cap` allows (WithdrawalError, unless
    `allow_withdrawals`) stops the run with the repository as it was. The writes then go through
    `write_all`, so a failure staging them cannot leave a half-synced tree either."""
    table = index(LAUNCHER_LOCALES if launcher else None)
    english_name = LAUNCHER_ENGLISH if launcher else GAME_ENGLISH
    english_file = lang_coverage.LangFile(lang / english_name)
    if english_file.problem:
        raise InventoryError(f"{lang / english_name}: {english_file.problem}")
    english = english_file.entries
    excluded = LAUNCHER_EXCLUDED_EXPORTS if launcher else PROJECT_ONLY_EXPORTS
    exported = inventory(translations, table, excluded)
    proofread = inventory(approved, table, excluded)
    # Every file in both folders is read and checked first, a proofread one without a
    # translations file included, so a broken export is named as broken either way.
    wanted = set(english)
    exports = {code: read_export(code, path, wanted) for code, path in sorted(exported.items())}
    checked = {code: read_export(code, path, wanted) for code, path in sorted(proofread.items())}
    # A proofread language with no translations file is one export of the project disagreeing
    # with the other — a partial download, not a language to skip in silence. The other way
    # round is ordinary: Crowdin writes no approved file for a language nothing is proofread
    # in, and `withdrawal_cap` is what keeps that from withdrawing marks in bulk.
    unexported = sorted(set(proofread) - set(exported))
    if unexported:
        raise InventoryError(
            f"{approved.name}: proofread export carries {', '.join(unexported)}, which "
            f"{translations.name} does not; an incomplete translations export?")
    planned = [plan_language(code, entries, checked.get(code), lang, review, english,
                             launcher=launcher)
               for code, entries in exports.items()]
    rows = [row for row, _ in planned]
    over = [row for row in rows if len(row["withdrawn"]) > withdrawal_cap(row["recorded"])]
    if over and not allow_withdrawals:
        raise WithdrawalError("\n".join(
            f"{row['code']} ({approved.name}): would take back {len(row['withdrawn'])} of its "
            f"{row['recorded']} proofread marks, more than the {withdrawal_cap(row['recorded'])} one "
            f"run may; an incomplete approved export? Run by hand with allow_withdrawals if the "
            f"approvals really were withdrawn" for row in over))
    if write:
        write_all([planned_write for _, writes in planned for planned_write in writes])
    return rows


def stage(lang: Path, folder: Path, write: bool = True,
          launcher: bool = False) -> tuple[list[dict], list[str]]:
    """The lang files under the names Crowdin's export uses, for the first `upload translations`.

    Crowdin reads translations from the folder the `translation` pattern in `crowdin.yml` names, which
    is a staging folder and empty on a fresh checkout. Without this step the first run would seed the
    project with nothing, and the download after it would carry no translation at all. A lang file that
    can't be read stops it before anything is written, English first: it says which keys may go up.
    """
    locales = LAUNCHER_LOCALES if launcher else LOCALES
    english_name = LAUNCHER_ENGLISH if launcher else GAME_ENGLISH
    source = lang_coverage.LangFile(lang / english_name)
    if source.problem:
        raise InventoryError(f"{lang / english_name}: {source.problem}")
    english = source.entries
    rows: list[dict] = []
    hand_kept: list[str] = []
    writes: list[tuple[Path, bytes | None]] = []
    for path in sorted(lang.glob("*.json")):
        code = path.stem
        if code == Path(english_name).stem:
            continue
        if code in NOT_IN_CROWDIN:
            hand_kept.append(code)  # `lmo`, `szl`: no Crowdin language to upload them to
            continue
        if code not in locales:
            # As `check` has it: a lang file nobody has placed must not seed nothing in silence.
            raise InventoryError(f"no Crowdin language for lang file {code}: add it to "
                                 "tools/crowdin_import.py")
        entries = existing_entries(path)
        # Keys the source no longer (or never) had cannot seed the project.
        entries = {name: text for name, text in entries.items() if name in english}
        name = locales[code][0].replace("-", "_") + ".json"
        writes.append((folder / name, render(entries, "\n").encode("utf-8")))
        rows.append({"code": code, "file": name, "keys": len(entries)})
    if write:
        write_all(writes)
    return rows, hand_kept


def check(lang: Path = LANG, launcher: bool = False) -> list[str]:
    """The table and the lang folder against each other: both directions have to line up."""
    locales = LAUNCHER_LOCALES if launcher else LOCALES
    english_name = LAUNCHER_ENGLISH if launcher else GAME_ENGLISH
    english_stem = Path(english_name).stem
    # The source itself first: without it every other file lines up against nothing, and a
    # missing or corrupt `en_us.json` used to pass this check in silence.
    source = lang_coverage.LangFile(lang / english_name)
    problems = [f"{english_name}: {source.problem}"] if source.problem else []
    problems += [f"no Crowdin language for lang file {path.stem}: add it to tools/crowdin_import.py"
                 for path in sorted(lang.glob("*.json"))
                 if path.stem != english_stem and path.stem not in locales
                 and path.stem not in NOT_IN_CROWDIN]
    problems += [f"lang file missing for Crowdin language {code}: {names[0]}"
                 for code, names in sorted(locales.items())
                 if not (lang / f"{code}.json").exists()]
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--scope", choices=["game", "launcher"], default="game",
                        help="which catalog to sync (default: game; launcher: launcher/lang)")
    parser.add_argument("--translations", type=Path,
                        help="Crowdin's export of every translation, one file per language")
    parser.add_argument("--approved", type=Path,
                        help="the same export with only proofread strings (export_only_approved)")
    parser.add_argument("--lang", type=Path, help="the lang folder for the scope")
    parser.add_argument("--review", type=Path, help="the review record folder for the scope")
    parser.add_argument("--dry-run", action="store_true",
                        help="print what would change and write nothing")
    parser.add_argument("--stage", action="store_true",
                        help="only copy the lang files into the folder Crowdin uploads translations "
                             "from (the first run's seed), then exit")
    parser.add_argument("--stage-dir", type=Path,
                        help="with --stage: the staging folder Crowdin's translation pattern names")
    parser.add_argument("--allow-withdrawals", action="store_true",
                        help="take back more review marks in a language than one run may "
                             "(MIN_WITHDRAWALS, WITHDRAWAL_SHARE); only for a run by hand")
    parser.add_argument("--check", action="store_true",
                        help="only check that the table covers every lang file, then exit")
    arguments = parser.parse_args(argv)

    launcher = arguments.scope == "launcher"
    translations = arguments.translations or (ROOT / "l10n/launcher" if launcher else ROOT / "l10n/game")
    approved = arguments.approved or (ROOT / "l10n/launcher-approved" if launcher else ROOT / "l10n/game-approved")
    lang = arguments.lang or (LAUNCHER_LANG if launcher else LANG)
    review = arguments.review or (LAUNCHER_REVIEW if launcher else REVIEW)
    stage_dir = arguments.stage_dir or (ROOT / "l10n/launcher" if launcher else ROOT / "l10n/game")

    if arguments.stage:
        try:
            rows, hand_kept = stage(lang, stage_dir, write=not arguments.dry_run,
                                    launcher=launcher)
        except ExportError as error:
            print(f"{error}; nothing was written", file=sys.stderr)
            return 1
        print(f"  {'code':<10}{'keys':>6}  file")
        for row in rows:
            print(f"  {row['code']:<10}{row['keys']:>6}  {row['file']}")
        print(f"\n{len(rows)} languages, {sum(row['keys'] for row in rows)} strings staged into "
              f"{stage_dir}; hand-kept: {', '.join(sorted(hand_kept))}")
        return 0

    if arguments.check:
        problems = check(lang, launcher=launcher)
        for problem in problems:
            print(problem, file=sys.stderr)
        kept = ", ".join(sorted(NOT_IN_CROWDIN))
        print(f"Crowdin languages: {len(LAUNCHER_LOCALES if launcher else LOCALES)} mapped, "
              f"{len(list(lang.glob('*.json'))) - 1} lang files, "
              f"hand-kept: {kept}, {len(problems)} problems")
        return 1 if problems else 0

    try:
        rows = sync(translations, approved, lang, review,
                    write=not arguments.dry_run, allow_withdrawals=arguments.allow_withdrawals,
                    launcher=launcher)
    except ExportError as error:
        print(f"{error}; nothing was written", file=sys.stderr)
        return 1
    if not rows:
        print(f"{translations}: no exported language the table names", file=sys.stderr)
        return 1

    print(f"  {'code':<10}{'keys':>6}{'written':>9}{'new':>6}{'changed':>9}{'checked':>9}")
    for row in rows:
        print(f"  {row['code']:<10}{row['keys']:>6}{row['written']:>9}{row['new']:>6}"
              f"{row['changed']:>9}{row['checked']:>9}")
    print(f"\n{len(rows)} languages, {sum(row['new'] for row in rows)} new keys, "
          f"{sum(row['changed'] for row in rows)} changed texts, "
          f"{sum(row['checked'] for row in rows)} recorded as reviewed")
    for row in rows:
        if row["dropped"]:
            print(f"\n{row['code']}: {len(row['dropped'])} translations change the placeholders of "
                  f"the English text, cannot be formatted, break a text rule (docs/translations.md) or are the "
                  f"English text, and were not written: {', '.join(row['dropped'][:5])}",
                  file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
