# The macOS launcher: Horizon.app in a .dmg

`package.sh BINARY VERSION OUTDIR` (run by `.github/workflows/launcher.yml` on macOS) makes:

- `Horizon.app`: `Contents/MacOS/horizon-launcher`, `Contents/Info.plist` (this folder's, bundle
  id `dev.horizon.launcher`, macOS 11 or later), `Contents/Resources/horizon.icns`
  (`packaging/icons`, from `cargo run -p xtask -- icons`).
- `horizon-launcher-macos-arm64.dmg`: the installer. Opening it shows the app and a link to
  Applications over `background.png` / `background@2x.png` (drawn from `background.html`); the
  player drags one onto the other. Built by [dmgbuild](https://github.com/dmgbuild/dmgbuild),
  which writes the Finder layout without a GUI session.
- `horizon-launcher-macos-arm64.zip`: the same app, zipped with `ditto`. The launcher updates
  itself from this: inside Horizon.app it replaces the whole bundle (copied beside it, then
  swapped in by renaming, then restarted); a bare `horizon-launcher` binary, as launchers before
  the app shipped, finds the binary inside the zip and replaces only itself.

## The command line tool

Horizon.app is the command line too: `Horizon.app/Contents/MacOS/horizon-launcher versions` does
what `horizon-launcher versions` does anywhere else. Dragging the app to Applications puts nothing
on Terminal's PATH, so when the launcher starts from the app it links `horizon-launcher` into
`~/.local/bin` and, if that folder isn't on the PATH already, adds one marked line to the startup
file of your shell (`~/.zshrc` on macOS, `~/.bash_profile`, fish's `conf.d/horizon.fish`, else
`~/.profile`). Open a new Terminal to use it. `horizon-launcher cli-path --remove`, or the switch
in Settings › About, takes the link and the line away.

## Signing and notarization

### Launcher

The [launcher workflow](../../.github/workflows/launcher.yml) uses Developer ID only for builds
on `main` on the signing Mac with the repository variable `MACOS_SIGN_IDENTITY` set. That Mac is
gone since December 2026, so a run goes there only by hand with `-f hosted_macos=false`. Any other run uses
[ad hoc signing](#gatekeeper-with-an-ad-hoc-build) for the app and skips notarization.
This includes hosted runs on `main` even when the repository has a signing identity.

On the signing Mac, [package.sh](package.sh) signs Horizon.app with the hardened runtime and a
secure timestamp, then notarizes and staples it before creating the update zip and disk image.
It signs, notarizes and staples the .dmg separately. Both Gatekeeper checks must report
`accepted` and `source=Notarized Developer ID`.

When running the script locally, the default is ad hoc signing. Set `MACOS_SIGN_IDENTITY` to a
Developer ID Application identity to sign the app and disk image. Also set `MACOS_NOTARY_PROFILE`
to notarize and staple both.

No entitlements are needed. The launcher checks an update's signature before swapping the new
Horizon.app in, and again where it lands; when it doesn't hold, the old app is put back.

### Game

The [Nightly workflow](../../.github/workflows/nightly-build.yml) passes `developer_id: false`.
The [game build](../../.github/workflows/game-build.yml) signs each macOS program ad hoc and
skips notarization in this case. Developer ID signing and zip notarization require both
`developer_id: true` and a nonempty `MACOS_SIGN_IDENTITY`.

### The signing keychain on the Mac mini

The signing runner (`MAC_RUNNER`, default label `horizon-release`) is a
LaunchAgent whose jobs run in their own security session, where the login keychain is locked.
So signing uses a keychain of its own, `~/Library/Keychains/horizon-signing.keychain-db`,
holding only the Developer ID identity, Apple's "Developer ID Certification Authority" and the
notarytool profile `horizon-notary` (an App Store Connect API key of Horizon's own Apple team,
YYJU63HSD4, the team of the signing identity; never a key of another team). Its password is the item "Horizon signing keychain" in the Agents vault.
`keychain.sh unlock` (each job's first macOS step) reads it with the fleet's 1Password service
account, unlocks the keychain, checks the identity and the profile are there and hands both to
the later steps; `keychain.sh lock` ends the job. Nothing secret is in the repository or on
GitHub, and nothing is printed.

Setting it up again (a new Mac, a renewed certificate):

1. `packaging/macos/keychain.sh create`: the keychain, locked after two hours idle and on sleep.
2. Set `MACOS_SIGN_IDENTITY` to the full certificate name before importing it. In Keychain Access on the Mac (the login keychain, *My Certificates*), right-click
   "Developer ID Application: <certificate holder> (YYJU63HSD4)", *Export…*, save it as a .p12 with a
   password; then in the Mac's Terminal `packaging/macos/keychain.sh import FILE.p12`. It asks for
   that password, imports the identity and its intermediate, removes any other identity, lets
   `codesign` use the key without a prompt and deletes the .p12. (The login keychain also holds
   other people's Apple Development and Distribution identities: never those.)
3. `packaging/macos/keychain.sh notary`: the notarytool profile, from team YYJU63HSD4's App Store
   Connect API key in the Agents vault (written to a private temporary file and deleted). Name its
   1Password item with `MACOS_NOTARY_ITEM`: the script's default still points at another team's key,
   which Horizon must never use.
4. Set the repository variable `MACOS_SIGN_IDENTITY` to that same full name.

The certificate and its intermediate expire on 1 February 2027: renew the certificate in the
Apple Developer account before then and repeat step 2.

Signing by hand, as the workflow does:

```sh
export MACOS_SIGN_IDENTITY="Developer ID Application: <certificate holder> (YYJU63HSD4)"
export MACOS_SIGN_KEYCHAIN=~/Library/Keychains/horizon-signing.keychain-db MACOS_NOTARY_PROFILE=horizon-notary
packaging/macos/keychain.sh unlock
packaging/macos/package.sh target/release/horizon-launcher 0.0.0 out
packaging/macos/keychain.sh lock
```

### Gatekeeper with an ad hoc build

An ad hoc build (a fork's, or `package.sh` without `MACOS_SIGN_IDENTITY`) is consistent and runs
on Apple Silicon, but Gatekeeper doesn't know the developer. The first time it is opened after
downloading:

- macOS 14 and earlier: right-click (or Control-click) Horizon in Applications, choose **Open**,
  then **Open** in the dialog.
- macOS 15 and later: open it once (it is refused), then **System Settings › Privacy & Security**,
  **Open Anyway** next to "Horizon was blocked", and confirm.

After that it opens normally, and its own updates don't ask again (they aren't downloaded by a
browser, so they carry no quarantine flag).

## Homebrew cask

On a Mac with [Homebrew](https://brew.sh), the launcher installs from the tap repository
`horizon-rust/homebrew-tap`:

```sh
brew tap horizon-rust/tap
brew install --cask horizon
```

`Casks/horizon.rb` installs `Horizon.app` from the release's `horizon-launcher-macos-*.dmg`
(`arm64` on Apple Silicon, `x64` on Intel). `packaging/macos/homebrew-cask.sh render VERSION SHA256SUMS OUT`
writes the cask with the release's `version` and both `.dmg` SHA-256 checksums; `auto_updates true`
tells Homebrew that the launcher updates itself, so `brew upgrade --cask horizon` is only needed to
move to a newer launcher release (or use `brew upgrade --cask` as usual).

`.github/workflows/launcher.yml`'s `homebrew` job runs after `publish` on every real `main` release
and commits that cask to the tap with:

```sh
GH_TOKEN=... TAP_REPOSITORY=horizon-rust/homebrew-tap packaging/macos/homebrew-cask.sh update VERSION SHA256SUMS
```

It reads `dist/SHA256SUMS` (the release's signed checksum list) and changes nothing when the cask
already has the same content. Setting it up:

1. Create the public repository `horizon-rust/homebrew-tap` with a `main` branch (a README is
   enough; the job creates `Casks/horizon.rb` on the first release) and add a README with the
   install commands above. `brew tap horizon-rust/tap` finds `horizon-rust/homebrew-tap`
   automatically.
2. Create a fine-grained personal access token scoped to `horizon-rust/homebrew-tap` with
   **Contents: Read and write**, and store it as the `HOMEBREW_TAP_TOKEN` secret of the repository's
   `release` environment. While the secret is unset (forks, the first setup), the job prints a
   notice and succeeds without touching the tap.
3. Optionally set the repository variable `HOMEBREW_TAP_REPOSITORY` (default
   `horizon-rust/homebrew-tap`) or `TAP_BRANCH` (default `main`) when running the script by hand.

The cask points at the release's signed, notarized `.dmg`; a fork's ad hoc build still installs,
but Gatekeeper warns on its first start ([Gatekeeper with an ad hoc build](#gatekeeper-with-an-ad-hoc-build)).
