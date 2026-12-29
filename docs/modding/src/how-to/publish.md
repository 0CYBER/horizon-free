# Publishing your mod

Horizon's registry lists mods, modpacks, resource packs and shader packs made for Horizon. Players find them at
[playhorizon.dev/mods](https://playhorizon.dev/mods) and in the launcher. Each file is checked before installation.

1. Run `cargo horizon-mod check target/horizon-mod/<id>.hmod` on your package and put its source in a public repository under a suitable licence.
2. Attach the file to a GitHub release of that repository and open a pull request on [horizon-rust/horizon-mods](https://github.com/horizon-rust/horizon-mods) adding your page and version record. Follow [Submit](https://github.com/horizon-rust/horizon-mods#submit), including the release asset URL in the PR description. Eligible files are checked and staged automatically; maintainers handle [exceptions](https://github.com/horizon-rust/horizon-mods#staging-by-hand). A reviewer checks the submission. The legacy form at [playhorizon.dev/mods/submit](https://playhorizon.dev/mods/submit) cannot take current SDK `.hmod` files.
3. Publish each new version the same way, with a new `[[versions]]` record. Published versions are pinned and never replaced: submit a new version instead.

Submit explicit version files; the registry refuses entries that follow repositories. The full rules are in [the registry index](../reference/registry-index.md).

Once it is published, its page and its card in the launcher show its rating: players signed in with GitHub on its
page give it 1 to 5 stars, one rating per account, which they can change. Its owners can't rate it, and nobody sees
who rated.

## Integrity and signing

- **Integrity.** Every download is checked against the SHA-256 the index lists before the file reaches the game
  folder.
- **Signing.** Signing is optional and recommended. If a project pins a minisign Ed25519 public key in its entry,
  every version must be signed with that key; the launcher marks unsigned projects as unsigned.
- **Takedowns.** A file the registry takes down (`revoked.toml`) is refused by the launcher and turned off where
  installed.
