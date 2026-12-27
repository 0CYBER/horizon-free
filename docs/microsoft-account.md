# Microsoft account sign-in and online-mode play

Horizon signs players in with their Microsoft account in the launcher and joins online-mode
(authenticated) servers like vanilla 26.4.1 does. The launcher plays only with an account that owns
Minecraft: Java Edition ([the owner gate](#the-owner-gate)), as that account, on LAN and
offline-mode servers too. There are no offline names. This note is the design, the status of each
part and what Ludovic has to register.

## What Ludovic registers (needs his accounts)

Nothing below can be done by an agent: the app registrations belong to Ludovic. A build without
the client ID can't sign in, so its launcher can't start the game ("This build of the launcher has
no Microsoft sign-in"); release builds have it.

1. **Azure app registration** (https://portal.azure.com → Microsoft Entra ID → App registrations →
   New registration):
   - Name: `Horizon` (shown to players on the Microsoft consent page).
   - Supported account types: **Personal Microsoft accounts only** (Minecraft accounts are
     consumer accounts; the launcher uses the `consumers` tenant).
   - Redirect URI: none needed for the device-code flow. If the form insists, add a
     "Mobile and desktop applications" redirect `https://login.microsoftonline.com/common/oauth2/nativeclient`.
   - After creating it: Authentication → Advanced settings → **Allow public client flows: Yes**
     (this enables the device-code flow; there is no client secret, Horizon is a public client).
   - API permissions: none to add. The launcher requests the scopes `XboxLive.signin offline_access`
     at sign-in time; `offline_access` gives the refresh token.
   - Copy the **Application (client) ID** (a GUID).
2. **Minecraft API access** (Mojang): new Azure apps are refused by
   `api.minecraftservices.com/authentication/login_with_xbox` (HTTP 403, "Invalid app registration")
   until Mojang approves them. Apply with the form linked from https://aka.ms/mce-reviewappid
   (Minecraft Java "App ID review"), giving the client ID above, the app name, the project URL
   (https://github.com/horizon-rust/horizon) and a short description ("open-source Minecraft Java
   Edition client written in Rust; signs players in to join online-mode servers"). Approval takes
   days to weeks; sign-in fails at the Minecraft step with "This app is not approved by Mojang yet"
   until then.
3. **Where the ID goes**:
   - Release builds: the GitHub repository variable (not a secret: client IDs are public)
     `HORIZON_MSA_CLIENT_ID`; the launcher's build reads it with `option_env!` at compile time.
   - Any build, at run time: the environment variable `HORIZON_MSA_CLIENT_ID` overrides the built-in
     value (empty or unset = not configured).

Never use another application's client ID (the official launcher's or another launcher's). The same
holds the other way: forks and derived launchers may not use Horizon's (docs/forking.md#microsoft-sign-in-in-a-fork).

## Flow (launcher)

All requests use HTTPS and JSON except the two OAuth calls (form-encoded):

1. **Device code**: `POST https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode`
   (`client_id`, `scope=XboxLive.signin offline_access`). The launcher shows the `user_code` and
   `verification_uri` (https://www.microsoft.com/link) with a copy button and opens the browser.
   The device code page takes whatever Microsoft account the browser is signed in to, and the flow has
   no option for an account picker (no `prompt`, no `login_hint`). To add a different account without any
   change to the Azure app (#3786), the sign-in panel offers **Open in private window**: the default
   browser's private window (`launcher/src/private_window.rs`: the `https` ProgId on Windows, LaunchServices
   on macOS, `xdg-settings` on Linux; `--incognito`, `--inprivate`, `--private`, `--private-window`) has no
   Microsoft session. Safari and unknown browsers get **Copy link** and a hint instead. **Use a different
   Microsoft account** opens `login.live.com/logout.srf` and then the code page.
2. **Poll** `POST …/consumers/oauth2/v2.0/token` (`grant_type=urn:ietf:params:oauth:grant-type:device_code`)
   every `interval` seconds; `authorization_pending` waits, `slow_down` adds 5 s, `authorization_declined`,
   `expired_token` and `bad_verification_code` end the sign-in with a message. Result: the Microsoft
   access token and refresh token.
3. **Xbox Live**: `POST https://user.auth.xboxlive.com/user/authenticate` with
   `AuthMethod=RPS, SiteName=user.auth.xboxlive.com, RpsTicket=d=<MS access token>`,
   `RelyingParty=http://auth.xboxlive.com`. Result: the XBL token and the user hash (`uhs`).
4. **XSTS**: `POST https://xsts.auth.xboxlive.com/xsts/authorize` with the XBL token,
   `SandboxId=RETAIL`, `RelyingParty=rp://api.minecraftservices.com/`. The `XErr` codes become
   messages: 2148916233 no Xbox profile yet, 2148916235 Xbox Live not available in the country,
   2148916236/2148916237 adult verification (South Korea), 2148916238 child account (needs a family).
5. **Minecraft**: `POST https://api.minecraftservices.com/authentication/login_with_xbox`
   (`identityToken = "XBL3.0 x=<uhs>;<XSTS token>"`). Result: the Minecraft access token (24 h).
6. **Entitlements**: `GET https://api.minecraftservices.com/entitlements/mcstore`: the account must
   own `game_minecraft` or `product_minecraft` (Game Pass included), else "This account doesn't own
   Minecraft Java Edition".
7. **Profile**: `GET https://api.minecraftservices.com/minecraft/profile`: UUID, name, skins, capes.
   404 = owns the game but has no profile yet ("Create your Minecraft profile on minecraft.net first").

## The owner gate

Decided 2026-10-27 (Ludovic, after a modder's suggestion): like other launchers, Horizon's
launcher starts the game only while an account in it owns Java Edition. Offline play stays
possible; the launcher just doesn't offer it on its own.

- **Play needs an owner.** Every Play (Home, instances and packs, `horizon-launcher play`,
  `modpack play`, the MCP's `play`) asks `account::launch` first. It asks the Minecraft services
  again for each account, the selected one first, until one owns the game: the token renewal
  (below) if due, then entitlements and profile. Without an owner the game doesn't start and Play
  says "Sign in with a Microsoft account that owns Minecraft: Java Edition to play", with Sign in.
- **The window says it once.** A player without an owner (one who played offline until now) sees
  the gate's screen once when the launcher opens: why Horizon needs the account ("like other
  launchers"), and Sign in, which shows
  the device code on the same screen. It comes back whenever Play is refused; Not now closes it,
  and Home keeps a Sign in row (`launcher/src/owner_page.rs`).
- **The answer lives with the tokens.** Each account’s saved sign-in keeps the last answer
  (`owns`), so accounts.json can't say yes. On macOS or where there is no keychain the answer sits in the
  secrets file with the tokens; a player can edit that file, as they can write keychain items with
  `secret-tool` or Keychain Access. With no network (or a sign-in that can't be renewed) the
  last answer stands: being offline never blocks a player who passed before, and the game starts
  without a session, offline. An answer of "doesn't own" (or no profile) blocks at once.
- **The account that plays owns the game.** The game plays as the selected account (else the
  first), which must own the game itself: another account's ownership doesn't let it play
  (`account::launch_for_game`). The project decided on 2026-11-09 that Horizon plays only with a
  Microsoft account that owns Minecraft: Java Edition: the offline names, their skins and capes,
  and 0.2.58's hidden developer option are gone. Files from older launchers still load; the next
  save drops them (`offline`, `offline_selected`, `looks` and `skins/` in accounts.json's folder,
  `dev_offline` in settings.json).
- **Who isn't affected:** the game binary itself (`horizon-client`, `horizon-ctl launch`, the
  harnesses, CI), the dedicated server and `horizon-server`, the website. There is no bypass flag:
  the launcher's tests use accounts in a memory store (`MemoryStore`, and `HORIZON_NO_KEYCHAIN`
  for the CLI and MCP tests, which then have no owner).

## Downloading the game for an owner

Decided 2026-10-27. This is the only exception to "Horizon never downloads the game", and it
applies only on the player's machine, for an account the owner gate just asked about. The
launcher's "Download and prepare" (`horizon-launcher prepare --download`) fetches the pinned
version straight from Mojang (`launcher/src/mojang.rs`): the version file, the client jar,
libraries, the asset index and the assets, each checked against the size and sha1 Mojang lists.
They go to `minecraft/` in the launcher's data folder, and the preparation runs as usual. The
download can be cancelled and goes on where it stopped. CI, agents, harnesses and the repo never
download or keep Mojang's files.

Refresh: the Minecraft token is renewed from the Microsoft refresh token (steps 2-5 with
`grant_type=refresh_token`) when it has less than an hour left, before every launch (the game uses
it for the whole session). The launcher renews it earlier in the background, once less than six
hours are left: every few minutes it looks whether one is due, and at once after the computer
wakes from sleep, so Play seldom renews. Play waits for a background renewal only when its own
token is past the hour.

The owner gate (steps 6-7) trusts the last "owns the game" answer for 24 hours while the token needs
no renewal: Play then starts without asking the services, and the launcher asks them again once the
game runs. A "no" from that check is kept and blocks the next Play; it never stops the running
game. An older answer, or a token that needs renewing, is asked at Play as before. The trust window
is the same one the offline rule already allows (with no network the last answer stands), shortened
to a day when the services can be reached; the CLI's `play` uses it too. A refused
refresh token (`invalid_grant`) asks the player to sign in again. Several accounts can be signed in;
one is selected. "Sign out" removes the account's saved secrets.

## Steam Deck Game Mode

Linux desktops can unlock a keyring that Game Mode cannot reach. In Desktop
Mode, sign in normally, select the account that plays and open **Settings →
Accounts → Save for Game Mode**. Do this only on a device you trust. Horizon
moves that sign-in to its encrypted file (below). Apps running as you can read
both the file and the local key without unlocking your wallet. No shortcut
changes this choice. **Use keyring** moves it back with the wallet unlocked.

The preference lives inside that account’s sealed entry. Refresh keeps it even
when the wallet answers, sign-out clears it and other accounts still use the
default policy. Older launchers can hand the entry back to the keyring.
The move holds the account operation and keychain write locks, publishes
the sealed entry first and then requests deletion of the old keyring copy.
If deletion fails the file still takes precedence. Restoring to the keyring
removes the file entry only after a successful keyring write.

## Token storage

- Windows, Linux and FreeBSD store the Microsoft refresh token, Minecraft access token and expiry,
  and last ownership answer under service `dev.playhorizon.launcher` and the Minecraft UUID.
  Windows Credential Manager takes at most 2560 bytes per item. Longer secrets use `<uuid>`,
  `<uuid>.1`, `<uuid>.2`, etc. Linux and FreeBSD use Secret Service (GNOME Keyring, KWallet).
- macOS uses only the encrypted `account-secrets.json` described below for Microsoft sign-ins and
  the Tailscale API access token. Ad hoc signatures change with updates, so trying to open old
  Keychain entries could prompt the player again. The launcher leaves those entries untouched,
  including on sign-out. Older versions can still use them. Choose **Sign in again** for each
  listed account and enter the Tailscale token again once. Later updates use the same file.
  On a typical Mac there is no machine ID in the paths checked by the launcher. A Time Machine
  backup or cloud copy of the folder can contain both the secrets and the key to read them.
  Other programs running as the same user can read both files. The Tailscale token grants
  administrative access to the tailnet.
- **Windows: "Windows Credential Manager is full" (Windows error 8, #4313, #4366).** Credential
  Manager refuses every new item with `ERROR_NOT_ENOUGH_MEMORY` once the player's store reaches an
  undocumented total size, whatever the item's size; it is not the computer's memory. The Xbox app
  and the Minecraft Launcher are known to leave hundreds of `XblGrts…` and `Xbl|…` items there. The
  launcher says so and nothing is saved; the player opens Credential Manager (Start menu) → Windows
  Credentials, removes entries they no longer use (`cmdkey /list` in a terminal lists them), and
  signs in again. Removing an entry can sign the app that made it out. The launcher never deletes
  other apps' items.
- `accounts.json` in the launcher's data folder keeps only public data: UUID, name, skin URL, which
  account is selected. Never a token.
- Linux and FreeBSD with no keychain answering (no Secret Service, a locked keychain, #5095): the
  secrets the keychain refuses go to `account-secrets.json` in the launcher's data folder instead,
  readable and writable by the player only (0600 on Unix) and never in plain text: the file is
  encrypted (ChaCha20-Poly1305) with a key derived from the computer's identity (`/etc/machine-id`,
  `/etc/hostid`) and a random secret of the install's own, `account-secrets.key` beside it (32
  bytes, 0600, made at the first write), so a copy taken off the computer (a backup, a synced home
  folder) can't be read elsewhere, and nobody can work the key out from what every user can read.
  On the computer itself the files' mode is what keeps other users out. A file sealed by an older
  launcher (machine identity only) is read once and sealed again under the new key. A file that
  doesn't open (another computer's, or changed) is never written over: remove it and sign in again. The
  launcher never picks one store for a run: every read takes the file's copy first (it was written
  while the keychain was away, so it is the newer one) and the keychain's otherwise, and writes go to the keychain
  unless it refuses or the account is saved for Game Mode. Each change to the file holds
  `account-secrets.lock` across its read and replace, and each write goes through a temporary file
  of its own, so launcher and CLI processes running at once lose nothing. The lock is never held
  while the keychain is asked (it can wait on an unlock prompt): a file entry the keychain took is
  removed only if it still holds what was read before, so another process's newer write stays and
  is read first. Writes to the keychain hold `account-secrets.keychain.lock` instead, with what they
  write read under it, so a hand-over never puts back a token another process renewed or signed out
  meanwhile; only keychain writes wait on a prompt, as they would on the keychain itself. Once the keychain refuses or doesn't answer (a dismissed prompt), the run stops
  asking it and keeps new sign-ins in the file, until it finds that another process handed the
  keychain a secret it saw in the file (one it put there, read there, or found there at its start). Except for sign-ins saved for Game Mode, every start
  hands the keychain what the file kept, one secret at a time up to the first it refuses; the rest
  stays in the file, which goes once it is empty. Signing out while the keychain is away leaves an empty entry for the
  account, which hides the keychain's copy until it can be deleted. A broken file is an error naming
  only its line and column, never what it holds. On these systems only sign-ins go there. The Tailscale access token
  (Internet servers) administers the player's whole tailnet, so without a keychain it stays in
  memory for the run (`account::keychain`). MCP's `account_list` says `secrets_file: true` while
  the file holds a sign-in (sign-out marks alone, or a file that can't be read, don't count).
- No keychain on Windows, or `HORIZON_NO_KEYCHAIN` (the launcher's own tests): secrets
  stay in memory for the run, and the launcher says "No keychain available: you are signed in until
  the launcher closes".
- Tokens never appear in logs, errors, `horizon-launcher` CLI output, MCP results or crash reports.
  Requests are logged by endpoint name only.

## Account status and renewal

Settings shows each account's current authentication status. “Ready for online play” means
its saved access token is not near expiry and its last ownership check succeeded; service
revocation can only be discovered by a later request. “Needs refresh” means its access token
has an hour or less left. On launcher startup, every few minutes and after a wake from sleep,
sessions with less than six hours left are renewed in the background; Play renews only those with
less than an hour.

**Refresh** explicitly renews an account even when its access token is fresh. Microsoft
rejecting the refresh credential marks the account **Sign in again** until a successful browser
sign-in replaces it. A network outage offers retry rather than discarding the account or
claiming it requires a full login. Unreadable keychain data is never overwritten by refresh.
If Microsoft rotates its refresh credential before Xbox/Minecraft fails, the rotated credential
is still saved so another attempt can recover.

`horizon-launcher account refresh NAME_OR_UUID` exposes the same operation (MCP:
`account_refresh`). `account list --json` includes public authentication status and token
expiry, never tokens. `account refresh NAME_OR_UUID --json` returns a status object, including when renewal
needs attention; callers inspect `state` rather than treating transport success as an online
session. Inspection, refresh and sign-out run off the window's drawing thread. Credential
operations are serialized in-process and between launchers using the same launcher data folder.

The reusable `account::session` API has no GPUI dependency. The launcher reads saved sign-ins
and handles browser sign-in. Account commands do not export session files. Play hands sessions to the
game as it starts, including sessions for splitscreen players. To use a renewed session in a
running game, restart the game through the launcher.

`account sign-in --for NAME_OR_UUID` starts the targeted sign-in described below from the command
line. It prints the link and code, refuses another Microsoft account, and leaves who plays unchanged.

### Profile heads, progress, and targeted re-sign-in

Microsoft accounts show their public Minecraft profile head in Settings, the selected-account
chip, and the account switcher. Skins are fetched on workers and cached by their texture URL
under `profile-heads/` in launcher data. Changing the skin invalidates that image; an unavailable
image uses the UUID's default skin from installed resources, or a neutral placeholder when
those resources are absent. The cache contains public images, never authentication tokens.

Account operations report the actual stage: waiting for account access, reading the saved sign-in,
renewing the Microsoft sign-in, Xbox Live, getting a Minecraft session, checking ownership,
loading the profile, and saving. A browser flow separately says it is waiting for the player.
Progress is public metadata and does not expose credentials through the UI or MCP.

**Sign in again** on an account row targets that exact Minecraft UUID. The browser instructions
name the expected player. Signing in to a different account is rejected before storing its
credentials or adding/selecting that identity. Retry keeps the same target; Cancel leaves the
saved account alone. Successful re-sign-in restores that account without changing the player
currently selected for Play. Adding a new account remains a separate action.

## Handing the session to the game

Vanilla's launcher passes `--accessToken <token>` on the command line, where every user of the
machine can read it in the process list. Horizon keeps it out of argv:

- The launcher writes `session-<random>.json` (mode 0600 on Unix, created new, in the game home's
  `sessions/` folder) with `{"name", "uuid", "access_token", "user_type": "msa", "xuid"}` and starts
  the game with `--session-file PATH`. It writes the file last, just before the process starts:
  preparing a game (building its mods) can take longer than the file lasts.
- The game reads the file at start and deletes it at once; the token lives only in the game's memory.
  A file older than two minutes is refused (and deleted), so a stale file can't be replayed.
- Without a session file the game is offline as today (`--name`, offline UUID).
- `HORIZON_SESSION_FILE` is the same as `--session-file` (development and harnesses).
- `--session-stdin` takes the same JSON on standard input instead, so nothing touches the disk (for other
  launchers: [the Launch API](api/launch.md)).


- While the game's Splitscreen setting is on (`splitscreen:true` in `horizon-extras.txt`), the
  other signed-in accounts get a session file each too, for splitscreen players to sign in with, listed in `HORIZON_ACCOUNT_SESSIONS` (`[{"name", "uuid", "file"}]`). Each token is renewed
  first when due; after ten seconds no further renewal starts (an in-flight request finishes).
  Accounts whose sessions cannot be provided are listed with `skipped` instead
  of `file`, with no token. They remain in the picker marked “(Offline)”, with a “Sign in again
  in the launcher” tooltip; valid sessions have a “Microsoft online” tooltip. The game logs
  unavailable accounts and still starts. These names can play in P1's world or on local offline-mode
  servers; external and online-mode servers require a valid session from the launcher.

## Online-mode login (game)

Vanilla's `ClientHandshakePacketListenerImpl.handleHello`, `Crypt` and authlib's
`MinecraftServicesSessionService.joinServer`:

1. `ClientboundHelloPacket` (server id, X.509 RSA public key, challenge, should_authenticate).
2. Generate a random 16-byte AES key (the shared secret).
3. Server hash: SHA-1 over `serverId` (ISO-8859-1), the shared secret, the encoded public key;
   `new BigInteger(digest).toString(16)` (signed two's complement hex, e.g. "Notch" →
   `4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48`, "jeb_" → `-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1`).
4. If `should_authenticate`: `POST` the session service's `join` endpoint
   `{"accessToken", "selectedProfile" (undashed UUID), "serverId": hash}`, the URL taken from the
   services discovery document (`https://discovery.minecraftservices.com/minecraft/client`, fetched
   once per game). Errors map like authlib's `MinecraftClientHttpException`:
   `ForbiddenOperationException` or 401 → "Failed to log in: Invalid session (Try restarting your
   game and the launcher)", `InsufficientPrivilegesException` → "Multiplayer is disabled…",
   `multiplayer.access.banned` / `FORCED_USERNAME_CHANGE` → "You are banned from playing online",
   5xx or no network → "The authentication servers are currently not reachable…". Without a session
   the game says "This server is in online mode. Sign in with your Microsoft account in the Horizon
   launcher to join it." (Vanilla goes on after a failed join on LAN-discovered servers, which then
   refuse the player anyway; Horizon stops at once.)
5. Send `ServerboundKeyPacket` (the secret and the challenge, each RSA PKCS#1 v1.5 encrypted with
   the server key), then AES/CFB8 (key = IV = the secret) both ways.

The connecting screen follows vanilla's states: "Connecting to the server..." until the encryption
request, "Logging in..." while joining the session service, "Encrypting...", then "Joining world...".
Code: `horizon-protocol` (`rsa.rs`, `crypto::server_hash`), `horizon-client` (`auth.rs`, `net.rs`).

Horizon's dedicated server verifies players when `online-mode=true`. A LAN or Play with Friends world
verifies its guests when the host is signed in, as vanilla's `IntegratedServer` does
(`OnlineMode::lan`); started without a session (the services couldn't be reached at Play) it
stays offline-mode. The host's own player joins through
memory and is never asked to authenticate.

`HORIZON_API_DISCOVERY` overrides the discovery URL, the counterpart of authlib's
`-Dminecraft.api.discovery.host`; it is how the harness points both the vanilla server and Horizon at
a local mock.

## Skins and capes (part b)

Profile properties (`textures`, base64 JSON) arrive in `ClientboundPlayerInfoUpdatePacket` for every
player and in the login profile for ourselves. Like authlib's `unpackTextures`, only URLs under the
discovery document's `profiles/getTexture` `validUris` (textures.minecraft.net) are fetched; skins
(classic/slim from the `metadata.model`), capes and elytra textures are downloaded over HTTPS on a
worker thread, cached on disk by texture hash (`assets/skins/xx/hash`, like vanilla's
`SkinManager`), converted from legacy 64×32 the way `SkinTextureDownloader` does and given to the
player renderer. Until a skin arrives the default skin for the UUID shows (as today).

## Chat signing (part d)

26.4.1's dedicated servers default to `enforce-secure-profile=true`. A client without a chat session
can join and play, but every chat message and signed command argument is refused with "Chat
disabled due to missing profile public key. Please try reconnecting." (`SignedMessageChain.Decoder.unsigned`).
To chat on such servers the game (`auth.rs`, `game/network/remote_chat.rs`, `horizon_protocol::secure_chat`):

- fetches the profile key pair from the services `player/getCertificates` endpoint with the Minecraft
  token, on a background thread at start and on each join (AccountProfileKeyPairManager): the PKCS#8
  private key, the X.509 public key, `publicKeySignatureV2`, `expiresAt` and `refreshedAfter`. Like the
  token, the pair stays in memory (vanilla's `profilekeys/` file is not written). Past `refreshedAfter` a
  new pair is fetched (checked at most hourly while playing, and on every join); a failed fetch keeps the
  old pair and tries again an hour later;
- sends `ServerboundChatSessionUpdatePacket` (random session UUID, key expiry, public key, Mojang's
  key signature) after each login packet, and again when the pair is renewed, only when the server
  plays the account under its own profile id (`isLocalPlayer`): an offline-mode server's offline id
  gets no session, so chat stays unsigned there as before;
- signs each chat message and each message argument of a command (`SignableCommand.of` over the
  server's command tree, e.g. `/msg`'s `message`) with SHA256withRSA over vanilla's
  `PlayerChatMessage.updateSignature` layout, one chain link each, and keeps the last-seen tracker
  (`LastSeenMessagesTracker`: the 20-message window, offsets, checksums, a `ServerboundChatAckPacket`
  past 64) and the 128-entry signature cache that unpacks other players' last-seen lists.

`tools/secure_chat_client_e2e.py` checks it against vanilla 26.3's server with a mock of the services
that issues certificates: online mode with `enforce-secure-profile=true` (signed chat logged as secure,
a `/msg` whisper delivered, a message flushed from Chat Delay still counted as seen, nothing refused) and
offline mode (unsigned chat, as before). Both also click commands: `sendUnattendedCommand`'s confirmations
(`game/network/remote_chat.rs`) ask before anything but a plain command, and a clicked command with a message argument
only reaches the chat box, for the player to send.

Chat from other players is checked as vanilla's client does (`ClientPacketListener.handlePlayerChat`,
`game/network/remote/mod.rs`, `secure_chat::MessageValidator`): a wrong global chat index disconnects, and a sender
with no list entry or a message its validator refuses shows the red, italic `chat.validation_error`. A
chat session the services' profile-key keys vouch for makes a keyed validator (the key not past its
expiry plus 8 hours, the signature, the chain); anything else makes the fallback, which accepts unsigned
messages, or none where the server enforces secure chat. The unit tests in `secure_chat.rs` cover the
validators; the script above doesn't send another player's chat.

## Harnesses

`tools/test_online_mode_parity.py` (dev only, needs no account): a local mock of the Minecraft
services (discovery document, `join`, `hasJoined`/`verify`, no public keys) and a vanilla 26.3
dedicated server in online mode started with `-Dminecraft.api.discovery.host=<mock>` (authlib
10.0.77's only override: it replaces the whole discovery URL; the old `minecraft.api.session.host`
style properties are gone). Horizon's
headless client (`HORIZON_NET_REPORT`) joins with a session file holding a mock token: the server
verifies the join through the mock with the hash it computed itself (so the RSA wrapping, the hash
and AES/CFB8 are all checked against vanilla's code), the player spawns, chats and runs `/list`.
Negative cases: a token the mock rejects (the client must show vanilla's "Invalid session" message)
and a client that skips the join (the server must say "Failed to verify username!").

Rust unit tests: server hash vectors (Notch, jeb_, simon), RSA wrapping round trip with a test key,
X.509 key parsing, AES/CFB8 vectors (already in `horizon-protocol`), the session file (permissions,
age, deletion), the error mapping. Launcher: the whole token chain against a local mock of the
Microsoft, Xbox and Minecraft endpoints, and the keychain abstraction with an in-memory backend.

## PR plan

- (a) Game: online-mode handshake, encryption, session join, session file, harness (15/15 checks
  against vanilla 26.3 on macOS).
- (c) Launcher: device-code sign-in, token chain, keychain, accounts UI, CLI/MCP (`account list`,
  `account sign-in`, `account sign-out`, never tokens), session file handoff.
- (b) Game: skins and capes over HTTPS, the real names and skins in game.
- (d) Game: chat signing (profile keys, chat session, signed messages and commands).

Each part ships on its own: online mode needs a session, which only (c) creates.
