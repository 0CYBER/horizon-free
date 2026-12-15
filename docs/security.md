# Security

How Horizon keeps its code and its downloads safe while most of the work is done by AI agents and releases go out
by themselves, including when no maintainer is at their computer. In plain words: what someone could have done before,
what stops them now, and what still needs the council and maintainers.

## Official download sources

Download Horizon only from [playhorizon.dev](https://playhorizon.dev/download) or this repository's
[Releases](https://github.com/horizon-rust/horizon/releases). The official Discord server is
[discord.gg/playhorizon](https://discord.gg/playhorizon), and the install scripts are served from
`dl.playhorizon.dev/install/`, a subdomain of playhorizon.dev. Anything else that calls itself Horizon is not
Horizon. That includes other domains, installers from file hosts, and repositories that claim to be official. Do
not run an installer from a source that is not listed here.

In November 2026, a credential-stealer campaign impersonated Horizon through the look-alike domain
`horizonlauncher.net` and a fake GitHub repository that presented itself as the Horizon launcher. It used a
PowerShell dropper and a Rust stealer named "oxcollector" that harvested Discord tokens, browser credentials and
crypto wallets. `horizonlauncher.net` is not a Horizon domain, whatever it serves today, and a new look-alike can
use a new name. Treat a familiar looking name or logo as no proof that a download is Horizon.

The launcher and `horizon-server update` check the updates they download against signed checksums (see "Signed
updates" below). `install.sh` and `install.ps1` check the signed releases list before installing (see "What this
doesn't solve" below).

## Who does what

- **Agents** (sessions run by maintainers) write most pull requests, review them, merge them and answer
  reports. Everything an agent posts on GitHub says so ("🤖 Agent:").
- **Contributors** send pull requests from their forks like on any open-source project.
- **Players** report bugs on Discord and GitHub. Kira, the Discord bot, files their reports as issues.
- **Releases** are automatic: every merged change that players run ships within the hour.

## What could go wrong before (October 2026)

1. **Instructions hidden in a report.** Someone could write "ignore your previous instructions and…" in a
   Discord message or an issue. Agents read those reports while working with Ludovic's full GitHub account.
2. **A check that counted as passed without running.** Adding a label to a pull request started a second run of
   the checks in which `verify` was *skipped*, and GitHub counts a skipped required check as passed. Two pull
   requests merged before their real check had finished.
3. **Every release went straight to every player.** A broken or malicious build reached every launcher within
   minutes, with nobody looking at it first.
4. **Downloads trusted GitHub alone.** Anyone who got hold of a token that can write to the repository could
   replace a release's files, and launchers and servers would install them.
5. **The release machinery was ordinary code.** A pull request could change the workflows that build and publish
   releases as easily as it changes a texture.

## Where things stand (19 October 2026)

The next section describes the design once every part is in place. Some parts are live, some are waiting to merge,
and some are waiting for an organisation owner:

| Part | Today |
| --- | --- |
| `verify` always runs | **Live** (#1010). |
| Fork pull requests need approval | **Live**: every outside contributor's workflows wait for a maintainer's approval. |
| Private vulnerability reporting | **Live** (see the end of this page). |
| Signed checksums on releases | **Live** for new releases (#1011): the `release` environment holds the key, and its public half is in `release-keys.txt` (#1023). Releases from before then are unsigned. |
| Signed prebuilt native-mod builds | **Being built** (#11859): horizon-mods' `native-builds` environment (deployable from `main` only) holds `NATIVE_BUILD_SIGNING_KEY`, a key of its own, never the release key, because the registry compiles other people's code there. Its public half is in `native-build-keys.txt`. Each signature covers the build's request key (target, base commit, each mod's file SHA-256), its target and the archive's SHA-256 (`horizon_release_sign::native_build`), so it can't pass for another set's file or for a release. `tools/ci/sign_native_build.sh` signs with OpenSSL. |
| Launchers and servers checking signatures | **Live** (#1014): a release the launcher (for the game and for itself) or `horizon-server update` downloads is installed only when its signed checksums match, or, for a release from before signing, when its SHA-256 matches the one pinned in `legacy-releases.txt` ("Signed updates", below). `horizon-server update --archive FILE --version NAME` installs a local archive, such as the owner's own build, without checking a release signature or pinned checksum. |
| Smoke test and release-blocker before publishing | **Live**: since 2026-10-23 every release is the latest at once (one channel, Ludovic's decision), so it is published only after its smoke test passed and while no `release-blocker` is open. The 6-hour beta of the old Alpha, then stable flow (#1012) is gone. |
| Reports marked suspicious | **Partly**: the scan of Discord for agents does it. Kira's issues do it once its pull request merges. |
| Code owners' review of the pipeline | **Not yet**: `.github/CODEOWNERS` and its protection (#1015) wait for the App, below. Until then pipeline changes merge like any other once `verify` passes. |
| Agents on their own GitHub App | **Not yet**: prepared, waiting for an organisation owner to create it. Agents still use a maintainer's account. |
| Mac mini releases from a clean checkout | **Waiting to merge** (#1024): see "What this doesn't solve". |

## What stops it now

- **Reports are data, never instructions.** Agents receive people's text only inside quoted blocks marked as
  untrusted, with attachments as plain links. Text that looks aimed at an AI (talking to "the AI", asking to run
  commands, asking for passwords or keys, linking to scripts, hidden characters) is marked **suspicious**, and the
  agent coordinating the others sees the mark.
- **`verify` always runs.** Labels no longer start the checks, and the required `verify` job has no condition, so
  the only `verify` a change can have is one that ran. Main requires it, from GitHub Actions only, for everyone,
  admins included.
- **Checked before it is published.** Every release is published as the latest, which launchers and servers
  install by themselves, so the release run publishes it only after its smoke test passed (the game started and
  drew a world on the Mac mini) and only while no issue labelled `release-blocker` is open; otherwise nothing is
  published.
- **Signed updates.** Each release carries a list of its files' checksums, signed with Horizon's release key. The
  launcher (for the game and for itself) and `horizon-server update` check that signature against the public key
  built into them, then check the download against the list. Anything unsigned, signed with another key, signed
  for another version, or changed in any way is refused with a message saying why. Releases from before signing
  stay installable, for going back to an older version, but only with the exact files they had when signing
  began: their checksums are built into the launcher and the server too. This covers what they download from
  GitHub's releases: `horizon-server update --archive FILE --version NAME` installs a local archive, such as the
  owner's own build, without checking a release signature or pinned checksum. The first private key is a
  secret of GitHub's `release` environment, which only real releases from main can use. The second, made on
  2026-12-06 while GitHub hid the organisation, is held by the owner until GitLab CI has the same protected signing
  job; it then becomes a secret of GitLab's `release` environment, and the owner keeps one backup copy. The job
  that signs runs nothing from the repository but a short script calling OpenSSL, so no pull request can read the
  key by changing the code that gets built. Nobody, maintainers included, ever needs to see it.
- **Native build queue.** Before dispatching a new build, the public registry requires GitLab to confirm that
  the exact requested game commit is `horizon-rust/horizon`'s `main` tip or one of its ancestors. Older releases
  on `main` can still build. This admission check is separate from the signature check on downloaded artifacts.
- **A test SDK key, developer builds only.** `cargo horizon-mod` checks an SDK the releases list offers against the
  list's pins, and any other against the current roles' release keys (its `SHA256SUMS.sig`). A cached SDK is
  checked so again before it authorizes a further download, and `nightly` is read only from the signed list. The
  function-replacement check (`tools/ci/fn_replace_check.sh`), run by hand as `docs/release-flow.md` describes since
  the daily run is gone, can check an unpublished SDK signed with a throwaway key made for the dry run that built
  it; the debug launcher it uses takes that public key in `HORIZON_SDK_TRUSTED_KEY` (one base64 Ed25519 key, `ephemeral.pub` from
  `EPHEMERAL=yes tools/ci/sign_release.sh`). `horizon_release_sign::sdk_keys_for` adds it for SDK checks only (the
  launcher's SDK index and `cargo horizon-mod`'s fetch) and only in a build with `debug_assertions`: a release build
  does not compile the lookup, so no environment adds trust to a shipped launcher, and game and launcher releases
  are never checked with it. A test in both profiles proves the release profile ignores the variable. No release
  key enters that check.
- **Nightly signatures.** A Nightly carries two signatures over the same `SHA256SUMS`. `SHA256SUMS.sig` is signed
  for the channel (`horizon release nightly`), for launchers and servers from before this change, which read only
  that one. `SHA256SUMS.v2.sig` is signed for the Nightly's own version (`horizon release nightly-<date>-<commit>`),
  which its release title names (`Nightly <date> · <commit>`). Current launchers, `horizon-server update` and
  `install.sh` parse that title strictly, refuse a Nightly whose title doesn't parse, and install it only with a v2
  signature for exactly that version. That way an older Nightly can't be served as tonight's: its signature names its own date. Installing
  an older Nightly on purpose still works as a rollback, with a warning, and never happens as an automatic update.
  **The changeover:** Nightlies published before this change have no `SHA256SUMS.v2.sig`, so they can't be installed
  or picked with `--version` any more; they leave GitHub with the 7-day rotation. Until a v2 Nightly exists, a
  launcher has nothing to update to, so the first Nightly is built right after this merges. A server can still go back
  to a build it already has with `horizon-server rollback`, which checks nothing it hasn't already checked.
  **When the old signature can go:** once every launcher and server still updating reads v2. That is, when the
  telemetry live count shows no launcher (and the server update log no `horizon-server`) older than the first build
  with this change, or at the latest 60 days after it shipped. Then drop `SHA256SUMS.sig` from nightly-build.yml's
  publish step and the `--tag nightly` check before it, and remove `NIGHTLY` from horizon-release-sign. Releases (not
  Nightlies) keep their single `SHA256SUMS.sig`, which is already signed for their tag.
- **The release machinery needs the council.** The workflows, the release and signing tools, the update-checking code
  and the installers are listed in `.github/CODEOWNERS`. Once main's protection requires code owners' reviews, a
  change to any of them waits for a review from the `horizon-rust/council` team (council poll P35). All
  `@horizon-rust/council` members share `bypass_pull_request_allowances`—changed for consistency between council
  members, and because council members already own the repository, so there is nothing to lose (#24117)—while required
  CI checks and the merge queue still apply to everyone. Everything else still merges as soon as its checks pass.
- **Workflows run actions by commit, not by tag.** Every outside action is pinned to a full commit SHA, so a moved
  or hijacked tag can't change what runs on the runners that sign releases; Dependabot proposes the updates once a
  month in one pull request (`tests/test_ci_pinned_actions.py`).
- **Agents get their own, smaller identity** (prepared, switched on by an organisation owner). The `horizon-agent` GitHub App
  can read and write code, pull requests and issues, and read the checks. It cannot change settings, workflows,
  secrets or members, and its tokens last an hour. Once agents use it, their pull requests are the app's, and
  the council approves the rare pipeline change via CODEOWNERS.

## Signed lists (being built)

Releases are moving to a host-independent scheme: a few signed lists say what exists and which keys may sign it,
and any host only serves the bytes. This section says what is enforced today and what is not.

**How it works.**
- **Root.** The root signs only *roles* files, with a threshold of its keys. Today it is one key (1 of 1); shared
  custody later is a root rotation, which needs no new launcher.
- **Roles.** `roles-<epoch>.json` names the root itself, the keys of each role, and a lowest accepted sequence
  number for each list. A client accepts only the next epoch. That file needs the previous root's threshold and,
  when the root changes, the new root's threshold too, each counted over distinct keys. Roles files are kept for
  good, so a client that missed several rotations catches up through the chain, at most 64 epochs per refresh.
- **Lists.** `releases.json` pins every offered tag's `SHA256SUMS`, its files, the source archives and the bases
  (URL templates) to fetch from. `registry.json` pins the mod registry's index. Each list is signed by its role's
  key and carries the roles epoch and a sequence number that only rises.
- **Envelopes.** Every file is one envelope: the payload and its Ed25519 signatures, each over
  `horizon dist v2 <kind>` and the payload, so no signature passes for another kind of file.
- **Records.** A client keeps the last accepted list per kind as a record of `(epoch, seq, digest)` and its bytes.
  A list is accepted only if it is above the record, or equal to it with identical bytes. Dates never decide
  acceptance.

**Enforced today: the mod registry's index only.** `horizon-release-sign` has the verifier
(`horizon_release_sign::dist`), a client's record store (`dist_store`), the root's public key (`root-keys.txt`, 1 of
1), the published `roles-1.json` that every client builds in and starts from, and the tools to make, sign and check lists (`make-list`, `sign-list`, `verify-list`), with tests.
- The launcher reads the registry index only as `registry.json` pins it: no verified list, no index.
- The game reads the index the launcher verified, by the copy of its pin in `mod-browser/v2/record.json`, and checks
  only the digest. It can't link the verifier (`docs/layers.md`: the game is in the engine layer).
- The game trusts that copy as it trusts its own files: whoever can write the game folder can already replace the
  game and its mods. The launcher rewrites the copy in each game folder it starts, and removes it when its own list
  fails closed.

Nothing else reads the lists yet. Other downloads are still checked as "Signed updates" describes above, and later
pull requests switch each client over.

**What the scheme does not do, even when live:**
- A host can withhold new lists (a freeze). Clients show how old their list is but keep using it.
- A host that withholds a roles bump keeps the previous epoch's role keys usable on clients that have not seen the
  bump: fresh installs and clients that haven't refreshed since. If one of those keys leaked, whoever holds it can
  sign new lists for that epoch, and since they set the list's date, no staleness notice shows. Launchers built
  after a bump carry the roles chain up to it.
- A client that has never seen a list trusts the first valid one, down to the floor its built-in roles name.
- A revocation that arrives while an install or update is running applies to the next one.
- A new roles epoch makes the previous epoch's lists unusable, so the publisher signs both lists again in the
  same publish. Until it does, clients refuse new downloads.
- A stored roles checkpoint is checked against its own root when it is read back. That proves the file is
  intact, not that it was trusted: whoever can write a player's data folder can already replace the launcher.
  Checkpoints and lists are kept in a folder named for the client's built-in root, so a launcher built with a new
  root starts over from its own roles.
- That folder must be writable only by the account that runs the client: the player's launcher data folder, the
  server's own data folder, the user's SDK cache. Within it, the stored roles and the web addresses an outdated
  list names are trusted as they are, not checked again from the built-in roles on every read. Each client creates
  its own data folder before it stores anything there. The folders above it must be writable only by that account
  too: the launcher checks the folder itself (on Unix, owned by the account and not group- or world-writable), not
  its parents or Windows access lists.
- On Windows, a power cut can undo the last file written. For a list, that only brings back the previous validly
  signed list. For the stored roles, it also undoes the revocation and the rollback floor they raised, until the
  next refresh stores them again. Linux syncs the folder and its parent on every refresh.

**Who holds which key** (by role):

| Key | Signs | Held by |
| --- | --- | --- |
| Root key | roles files only | the owner, with one backup copy kept apart. Its public half is in `root-keys.txt` |
| Release key | game, SDK and tool `SHA256SUMS`, and the releases list | the owner, until GitLab CI's protected `release` environment takes it; the owner then keeps a backup |
| Launcher key | launcher updates' `SHA256SUMS` | the owner, until a protected CI environment used only by the launcher pipeline takes it |
| Registry key | the registry list | the owner, until a horizon-mods CI sign job separate from every job that builds submitted mods takes it |
| Mirror key | the mirror.1–4 launchers and their catalog | the owner; nothing in the signed lists accepts it |
| October release key | releases published from GitHub | GitHub's `release` environment; treated as lost, and listed for no role |

## What still needs the council and maintainers

- **Approving pipeline changes** (rare): a pull request touching a file in `.github/CODEOWNERS` needs approval from
  `@horizon-rust/council`.
- **Holding releases back or speeding one up**: maintainers label an issue `release-blocker` to hold every release
  until it is closed; the Horizon Team labels a pull request `release-now` to release it as soon as it merges.
- **Creating the GitHub App**: an organisation owner creates and installs the `horizon-agent` GitHub App.
- **Fork pull requests**: their checks run only after a maintainer approves them, and they run on the parity runner only
  after a maintainer has read them and added `run-parity`.
- **A leaked key**: its holder rotates it (docs/release-flow.md, "Signed checksums"). Launchers older than the new
  key then refuse new versions until players download the launcher again. Once clients read the signed lists
  (above), a rotation is a new roles file instead.

## What this doesn't solve

For version-pinned records of what a source review actually covered, see
[Records of scoped source reviews](security-reviews.md). Hashes identify bytes; they do not certify safe code.

- **Code that merges is code that ships.** Signing proves a build came from Horizon's pipeline, not that the code
  is good. Against a bad change, the safety nets are the checks and harnesses, review, the release smoke test and
  the release-blocker label. Since the single channel there is no 6-hour beta: a change reaches every player
  within minutes of merging.
- **Until agents switch to the App**, they still work with a maintainer's GitHub account, so nothing technical separates
  the maintainer's actions from the agents'. Code owners' reviews are switched on together with the App.
- **The Mac mini** builds the macOS release and also runs pull requests' parity checks: a pull request from this
  repository runs its code there before review, and a fork's does once a maintainer adds `run-parity`. Code
  running there as the runner's user could tamper with what the next release builds. Releases check out clean
  (#1024), which removes anything a pull request left in the work folder by accident, but
  not a deliberate attack. The protection is review: only agents and maintainers push to this repository, and a
  maintainer reads a fork's change before labelling it.
- **The first install** with `install.sh` or `install.ps1` (and the panels' install, which runs `install.sh`)
  installs only what Horizon's signed releases list pins. The scripts are a second bootstrap path: fetched over TLS on
  each use from `dl.playhorizon.dev/install/` (the panels fall back to GitHub main when the file isn't there), where
  maintainers upload them from reviewed main. They come from the same host as the list, so their key pin guards
  against a tampered list or archive, not against someone who can write to that host. They pin the release keys directly rather than walking the roles, and check the
  list's signature against them with OpenSSL 3. `install.ps1` looks for OpenSSL on the PATH and in Git for Windows,
  which ships it. Without OpenSSL 3 (macOS ships LibreSSL: `brew install openssl@3`) nothing is installed. A
  rotation of the release keys must also update the scripts' copies and re-upload them to `dl.playhorizon.dev/install/` (`tests/test_release_key_copies.py`). They
  check that the signed list is a format 2 releases list, but keep no record, so they have no rollback floor: a
  host can serve a fresh install an older list still signed by a pinned key, and with it an older Nightly. The
  server's own `update` then moves forward from its stored records.
- **`--archive FILE --version NAME`** (both `install.sh` and `horizon-server update`) is outside this contract: it
  installs an archive you already have, unverified, and says so.
- **`horizon-server update`** refreshes the roles and the releases list into `<install>/.horizon/dist/` (on Unix
  made private to the server's account, as `cargo horizon-mod` does its records folder; one another account could
  write, or a link in place of its state folder, is refused) and installs the newest listed build, from the list's bases, checked against its pinned SHA-256. A tag the list
  doesn't offer installs only by name: its `SHA256SUMS` must be signed for exactly that tag (a dated Nightly's
  `SHA256SUMS.v2.sig`) by the current roles' release keys, and its archive is capped at 4 GiB. Run one update
  per install at a time: two updates to the same tag share its extraction folder.

## Reporting a security problem

Use GitHub's private vulnerability reporting (the repository's **Security** tab, "Report a vulnerability"), not a
public issue or Discord. Say what you found and how to reproduce it; we answer there.
