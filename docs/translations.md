# Translations

Horizon's own text (its menus, settings and the launcher) is translated into about 85 languages. Vanilla's text
comes from the player's own Minecraft install and is not translated here. Most of Horizon's translations were
written by machine, and players reported some of them as wrong, so the project decided on 2026-11-09 that every
machine-written string carries an **unreviewed** mark until a person who speaks the language has read it. Players see
no difference: the mark lives in a file the game and the launcher never read.

Translating and checking the game's text happens in [Crowdin](https://crowdin.com/project/horizon-client): a
translator writes a string there, a proofreader approves it, and the nightly sync turns that approval into the
reviewed mark. This page is the repository side of that — what the sync writes, what a mark is worth, and what is
still hand-kept.

## Where the text lives

| | Files | Keys | Read by |
|---|---|---|---|
| Game | `crates/horizon-client/assets/horizon/lang/<code>.json` (`fr_fr`, `de_de`...) | `horizon.options.foo` style; `en_us.json` is the reference | `crates/horizon-client-core/src/lang.rs` (`Text::tr`, `lang::get`); a missing key falls back to English |
| A crate's own text | `crates/<name>/assets/lang/<code>.json`, the same shape | the crate's own keys, never one of the engine's | the same, once the crate registers them ([layers.md](layers.md#lang-files-horizon_platformlang)) |
| Launcher | `launcher/lang/<code>.json` (`fr`, `de`, `pt-br`...); `en.json` is the identity source catalog | the English sentence itself | `launcher/src/i18n.rs` (`tr("…")`, `trf("… {arg} …")`) |
| Review record | `tools/lang_review/game/<code>.json`, `tools/lang_review/<crate name>/<code>.json`, `tools/lang_review/launcher/<code>.json` | the same keys, with the text a person checked | `tools/lang_coverage.py` only |

An entry is **reviewed** when the review record holds its key with exactly its present text. Anything else is
unreviewed: an entry the record does not hold, and one whose text changed since a person checked it (so a later
machine edit makes it unreviewed again). New strings need no extra step: added by machine, they start unreviewed.

## Crowdin

[The project](https://crowdin.com/project/horizon-client) carries the game's
text and the launcher's. `en_us.json` and `launcher/lang/en.json` are its source files
(the launcher's keys are the English sentences, so its source catalog maps each sentence to
itself), and `.github/workflows/crowdin.yml` is the whole sync:

- a push to `main` that changes either source file uploads the English text, so a translator sees
  a new string the day it lands;
- the nightly run (and a run by hand, which says which half to do) downloads two exports and opens one pull
  request, `tooling: translations from Crowdin`: every translation into `l10n/game` (and
  `l10n/launcher` for the launcher's), and the strings a proofreader approved into
  `l10n/game-approved` (and `l10n/launcher-approved`). Neither folder is committed — `tools/crowdin_import.py` reads them, writes the lang
  files and the review record, and the workflow commits the result.

**An approval in Crowdin is what clears the mark.** The import records a key as reviewed exactly when the approved
export carries the text the lang file now has, so a translator's edit that nobody proofread takes the mark off again
by itself, and no one has to run `--mark-reviewed` for Crowdin's work. A withdrawn approval takes it off too: the
record of what the sync wrote last time lives in `tools/lang_review/crowdin/<code>.json`, so the sync replaces its
own entries and leaves every entry a person put there by hand alone. The tool's own `--mark-reviewed` stays for
wording that arrives through [#translations](https://discord.gg/playhorizon) instead.

What the project does not check, the import does:

- **Placeholders.** A translation the game cannot format (`%d`, `%q`, a `%` at the end: the game would show the
  template as written), or that fills in other arguments than the English text, is dropped and reported; the
  language keeps the text it had. `%s %s` and `%2$s %1$s` fill in the same two, so a translation may reorder them.
  Where English writes a percent sign as `%%`, the translation still has to show one (`%%`, or a `%` that starts no
  field, as in `50 %`). The keys whose English text is read as plain text and never formatted are listed in
  `tools/lang_unformattable.json`, a list that may only shrink: a Python and a Rust test pin its exact keys, so adding
  one means changing reviewed test code, and the Rust test fails once a listed key's English formats.
- **Launcher holes.** Launcher strings fill `{name}` holes (`trf`), not `%s` fields, so the
  import checks a launcher translation against the English sentence's hole set
  (`acceptable_launcher` in `tools/crowdin_import.py`, `holes` in `lang_coverage.py`): a hole
  dropped or invented is dropped and reported the same way a broken `%s` field is.
- **Control characters.** A translation that carries a control character is dropped and reported: a line break is
  fine, a tab or a bidi embedding, override or isolate control only where its English text has one.
- **Project-only locales.** Pirate English (`en-PT`) and Traditional Chinese (`zh-TW`) are enabled in Crowdin
  but have no local game or launcher catalog yet. The importer skips their files in both downloads; their
  translations and approvals stay in Crowdin until those catalogs exist. Never treat them as European
  Portuguese (`pt-PT`) or Simplified Chinese (`zh-CN`). Other unknown locales still fail the import.
- **Broken exports.** An export file that names no language the table knows, or a second file for the same
  language, in either download fails the run before anything is written, and so does an export that is not a flat
  map of key to text, repeats a key, is larger than 4 MiB (no more is read) or holds a string longer than 4,096
  characters; the message names the language and the file. An empty file or `[]` is a language with nothing
  exported. A download folder that does not exist, holds anything but one `<locale>.json` per language, or (for
  the approved download) names a language the translations download does not fails the run the same way. A folder
  that exists but omits a language is different: Crowdin writes no approved file for a language nothing is
  proofread in, so that language's recorded marks are withdrawn — but only within the one-run cap in the rules
  below; more than that fails the run and writes nothing, as a partial approved download would look the same.
  A lang file that exists but does not parse is refused
  rather than overwritten, and every write is staged beside its target and renamed into place only once all of
  them are ready.
- **Untranslated strings.** Crowdin writes the English sentence into a string nobody translated unless the export
  skips them; both downloads ask it to skip (`skip_untranslated_strings`), and the import drops a value that is the
  English text unless the lang file already holds exactly that. A language whose word really is the English one
  keeps it.
- **Key set.** A key the English file no longer has is not imported, and a key English gained is untranslated until
  someone writes it — the game falls back to English meanwhile.

The first run is manual, with **upload_translations** ticked: `tools/crowdin_import.py --stage` copies the lang files
into `l10n/game-staged` — the folder the workflow's `upload_translations_args` names with `-t` — so the strings already in the repository
reach the project instead of an empty staging folder, and the download after it has something to compare with. The
download writes into `l10n/game` instead, one folder per direction, so a language the download carries nothing for
cannot keep the staged text. The launcher stages the same way, into `l10n/launcher-staged`, and a first run uploads it from
there in its own step of the workflow. After that only what changed moves. Enabling the workflow takes the repository variable `CROWDIN_ENABLED` and the secrets `CROWDIN_PROJECT_ID`
and `CROWDIN_PERSONAL_TOKEN`; without them it stays switched off.

**The pull request can also put itself in the merge queue.** With the repository variable `CROWDIN_AUTOMERGE` set to
`true`, the run that opened or updated `l10n/crowdin` waits for that pull request's checks and, when they are green,
adds it to `main`'s merge queue (`enqueuePullRequest`, bound to the commit it pushed). Every merge to `main` releases
automatically, so a proofread string reaches the players with the next build instead of waiting for someone to press
the button. It is the one pull request that may merge itself, and [release-flow.md](release-flow.md#merging) says
what holds it back.

What that takes, and what it doesn't:

- the secret `CROWDIN_PAT`: a fine-grained token for this repository only, with `contents` and `pull requests`
  write and no ruleset bypass. A push or a pull request made with `github.token` starts no workflows, so its
  `verify` would never run. Only the job that pushes holds it — the download and import job runs with the
  built-in token and hands its change on as a patch, deletions included, which is unpacked outside the checkout
  and applied only once every path in it is a language file or the record, and the push itself gets the token
  from a helper that lives for that one command. Crowdin's action never sees it;
- the queue takes a pull request that is green **now**, it cannot be armed ahead of time: this repository's
  `autoMergeAllowed` is `false`, so "Allow auto-merge" is not a switch anyone can flip and `gh pr merge --auto`
  has nothing to enable. That is why the run stays with the pull request until its checks are done;
- the ruleset on `main` must require `l10n (changed paths)` (`.github/workflows/l10n-paths.yml`), so a later push
  cannot add a file to the branch after it was queued; that check runs main's own definition of the workflow
  (`pull_request_target`), so a branch cannot edit the check that judges it. Nothing else has to be set: `main` already requires the
  merge queue.

A format conversion the game cannot render still passes `verify` and then reaches a player as the raw template
([#19966](https://github.com/horizon-rust/horizon/issues/19966) tracks that check, which the import does not do yet);
the guard above is about who wrote a string, not about how it is formatted.

What gets imported does not change: the placeholder, untranslated and key-set guards above run before the commit
exists, the pull request carries only the lang files and the review record, and `tools/l10n_merge_guard.py` holds it
back unless every changed string is in the export this run's proofreaders approved. A language whose strings nobody proofread keeps
waiting for a Team member, exactly as before.

Not in Crowdin, and still hand-edited: `lmo` and `szl` (Lombard and Silesian) in both catalogs —
Crowdin has no such languages. The launcher's language list is still fixed in code
(`Language::ALL` in `launcher/src/i18n.rs`); Crowdin carries every code in it except those two,
plus `zu` (Zulu), which only the launcher has.

## What is left to review

```sh
python3 tools/lang_coverage.py --summary                   # one line per file, "unreviewed N" at the end
python3 tools/lang_coverage.py --unreviewed --lang fr_fr fr # every unreviewed entry, its English and its text
python3 tools/lang_coverage.py --json                      # the same, for a script ("unreviewed" per file)
```

## Reviewing a language

Review happens in **Crowdin**, and [#translations on Horizon's Discord](https://discord.gg/playhorizon) is where you
get in and where a single wrong string is still reported.

1. **Review a whole language**: ask in #translations for a Crowdin account and the proofreader role for your
   language. The untranslated strings, and the ones a machine wrote, are the work list; the ones you approve are
   what the next pull request records as reviewed.
2. **Report a wrong string**: post the language, where you saw it (screen, setting, launcher page), the current text
   and the better text. Anyone can do this; you don't need GitHub.
3. **A report can also land as a pull request**: a maintainer or agent changes the lang file with your wording and
   records the checked entries as reviewed. **The same wording has to be entered in Crowdin as well** (as a
   translation, approved by a proofreader): the sync writes the game's text from the project, so a change that only
   exists in the repository is replaced by the project's text at the next run. The repository-only path stays for
   what Crowdin does not carry — `lmo` and `szl`, in the game and launcher catalogs alike:

   ```sh
   python3 tools/lang_coverage.py --lang fr_fr --mark-reviewed horizon.options.foo horizon.options.bar
   python3 tools/lang_coverage.py --lang fr --mark-reviewed --keys-file checked.txt   # one key per line
   ```

   `--mark-reviewed` records the entries' present text, so change the text first, then mark it. It also drops
   entries the file no longer has. A code that is both a game and a launcher file (`lmo`, `szl`) needs
   `--game-only` or `--launcher-only`. Pull requests that only change translations take no label.

## Rules

- **Only a person who speaks the language clears a mark**: a Crowdin proofreader's approval, or a wording quoted in
  the pull request from a #translations report. Never run `--mark-reviewed` on machine-written text, and never on
  text an AI tool rewrote, even when it reads well.
- A new launcher string still needs an entry in every launcher lang file (`launcher/src/i18n/tests.rs` checks it),
  and a new game string falls back to English where a language lacks it. A machine translation is fine for both: it
  starts unreviewed by itself.
- Keep placeholders as they are (`%s`, `%1$s` in the game, `{name}` in the launcher): `lang_coverage.py` reports a
  changed one, the Crowdin import refuses to write it, and `lang.rs`'s test fails on a bundled one. Both read
  templates the way the game's formatter does (`tests/fixtures/translation_templates.json` holds the cases they share).
- A game translation keeps what its English text allows; the import drops a string that doesn't, and `lang.rs`'s
  test fails on a bundled one (`tests/fixtures/translation_text_rules.json` holds the cases both read):
  - **formatting codes**: the same `§` codes as the English text, in the same order and as many (a `§` hides the
    character after it, any one; ASCII letters match without case), so no added colour, style or `§k` obfuscation;
  - **line breaks**: at most twice as many as the English text has, so none where it has none;
  - **length**: at most 4× the English length in characters or the English length + 80, whichever is more, and no
    token of more than 60 characters the game cannot wrap unless the English text has a longer one. A token is what
    lies between spaces and line breaks, the only places the game breaks a line (a no-break or ideographic space
    doesn't count); letters of a script written without spaces (Han, kana, Hangul syllables, Thai, Lao, Khmer,
    Myanmar) don't count towards it, everything else in it does, their marks and unassigned code points included;
  - **invisible characters**: none of these the English text lacks: zero-width space, word joiner, line and
    paragraph separators, byte order mark, soft hyphen, combining grapheme joiner, Mongolian vowel separator, Hangul
    fillers, Khmer inherent vowels, interlinear annotation controls, invisible operators, deprecated, shorthand and
    musical format characters, tags, noncharacters and private-use characters. A variation selector
    (Mongolian ones included) only after a character. Joiners (U+200C, U+200D) and direction marks (U+200E, U+200F,
    U+061C) stay allowed;
  - **combining marks**: at most 4 in a row unless the English text has more, a joiner, emoji modifier or other
    format character or grapheme extender between them not ending the row (today's files stack at most 3);
  - **controls**: no control character but a line break, and a tab or a bidi control only where the English text
    has one; bidi embeddings, overrides and isolates close in order, and no more open than in the English text.
- Which characters are such letters, marks and extenders comes from `tools/lang_unicode_tables.json`, the one
  table both sides read. `tools/gen_lang_unicode_tables.py` writes it from three files of the Unicode Character
  Database (`UnicodeData.txt`, `Scripts.txt`, `auxiliary/GraphemeBreakProperty.txt`), which are not committed; the
  table records their version and SHA-256. To move to a newer Unicode, download those into an empty folder outside
  the repository, run `python3 -I tools/gen_lang_unicode_tables.py <the three paths>` and update the version the
  table test expects.
- One import takes back at most 3 review marks in a language, or 10% of those the sync recorded for it if that is
  more; a run that would take back more fails with the language named and writes nothing, since a partial approved
  export looks just like that. Only a run by hand with `allow_withdrawals` ticked passes `--allow-withdrawals` and
  lets a real bulk withdrawal through.

## How the first record was made

On 2026-11-09 every entry of every lang file was traced to the commit that last changed it (`git blame -M`). An entry
counts as written by a person, and went into the record, only when that commit:

- was not made under an agent's identity (`Ludovic Marie`, which his agents commit as, `Horizon agent`, `Claude`,
  bots) and is not a merge,
- has no AI co-author or AI mention in its message (Claude, Codex, GPT, Copilot, Cursor, Gemini, DeepSeek,
  opencode...),
- changed at most three non-English lang files,
- and is by an author whose lang changes, over the whole history, cover at most two languages (a person writes the
  one or two languages they speak; an author covering ten is a tool).

That kept 1,917 entries by nine contributors (Czech, German, Japanese, Brazilian Portuguese, Russian and Turkish).
The rule errs towards unreviewed: a wrong "unreviewed" costs a reviewer a glance, a wrong "reviewed" hides a bad
string. Everything else, about 197,000 entries, starts unreviewed.
