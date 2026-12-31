# Operations: running Horizon by hand

How the Horizon Team and the council keep Horizon working when agents and self-hosted runners are offline. Each section says what normally happens by itself, who can do it by hand, and what to do when it breaks.
How decisions are made is in [GOVERNANCE.md](../GOVERNANCE.md); how a change reaches players is in
[release-flow.md](release-flow.md). This page only says how to operate them.

## Who can do what

| Who | Can |
| --- | --- |
| **Horizon Team** (GitHub team `horizon-team`, write access) | Review, label and merge pull requests; approve a fork's workflow runs; re-run failed jobs; start workflows by hand (`gh workflow run`); add `release-blocker` to an issue; merge in horizon-mods (form pull requests too) and upload its `staging` files |
| **Trusted reviewers** (`.github/trusted-reviewers.txt`) | `/nightly`, `/close`, `/reopen`, `/label`, `/unlabel`, `/unclaim` by comment ([release-flow.md](release-flow.md#trusted-reviewers)) |
| **Merge reviewers** (`.github/merge-reviewers.txt`) | `/merge` by comment on someone else's pull request, inside the folders and until the day their line names ([release-flow.md](release-flow.md#merge-reviewers)) |
| **Council** (🏛️ Council on Discord) | Decide by poll (`/vote`, `/poll start`); emergency actions (GOVERNANCE.md 4.6) |
| **Organisation owners** | Repository variables and secrets (`SELF_HOSTED_CI`, `RELEASES_PAUSED`), branch protection, adding people to GitHub teams, merging past a missing review, the security advisories |
| **Code owners** (`.github/CODEOWNERS`: the team `horizon-rust/council`, P35) | Approve pull requests that touch `.github/`, `tools/ci/`, the release, signing and update code; share `bypass_pull_request_allowances` for consistency across council members (#24117) |

All current council members are organisation owners. For shared project accounts the council approved
admin access for every member (P53 and P58, [decisions D27 and D32](https://mcp.playhorizon.dev/decisions.json)).
Check the service's own access list before relying on a particular member to act.

## Merging a pull request

Nobody merges automatically. A Team member:

1. Reads the whole diff. For a fork, do it before approving its workflow runs (they wait under **Actions**:
   "Approve and run") and before adding `run-parity`.
2. Waits for `verify`, the one required check. A pull request that changes no Rust finishes it in about a minute.
3. Merges with a merge commit once `verify` passed, no change request is open and every comment has been read. A
   "don't merge" from anyone holds it. Never merge your own pull request, never use `gh pr merge --auto`, never
   force-push a contributor's branch (merge main into it instead).

Risky pull requests (saves, the network or server thread, world generation, the launcher's installs and updates,
the harnesses, anything over ~3000 lines of code) get `needs-proof` and wait until someone has played the change: both
single-player paths, a LAN guest, a screenshot for anything visible. The list is in
[release-flow.md](release-flow.md#merging).

A pull request that touches a CODEOWNERS path needs a code owner's approving review: GitHub keeps its merge button
locked until then. Leave it open and say in the thread that it waits for a code owner.

Review agent-authored pull requests like any other. Close stale ones without deleting the branch.

## Releases

Everything below runs by itself on GitHub; you only step in when something is wrong.

- **The Nightly** is the only build players get. The train (`release.yml`, every 10 minutes) starts one after 5
  player-facing merges, or when the oldest has waited 6 hours, or at once for a pull request labelled
  `release-now`. Only a commit where both `checks` and [hosted parity's full run](ci-runners.md#the-nightlys-gate) passed ships. Its build also builds and
  publishes the mod SDK of that commit ([release-flow](release-flow.md#mod-sdk)). Any Horizon Team member may add `release-now`
  for an urgent fix (P33, [decision D6](https://mcp.playhorizon.dev/decisions.json)).
- **Stopping Nightlies:** open an issue about the problem and label it `release-blocker`. Nothing is published
  while it is open, forced builds included. Close it when the fix is on main.
- **Rolling back:** revert the pull request and merge the revert. Players can pick an earlier build on the
  launcher's Versions page meanwhile.
- **The reviewers' picks:** `/nightly status` shows the set, `/nightly clear` builds main alone.
- **Launcher releases** follow the same train (`launcher.yml`).

The Nightly's macOS builds and its smoke test run on GitHub's hosted macOS runners. The vanilla harnesses
they wait for run on Blacksmith's. parity-main, a second look every night, runs on the dedicated z2-mini Linux runner
described below; no Nightly waits for it.

## Checking code owners

The [CODEOWNERS report](https://github.com/horizon-rust/horizon/actions/workflows/codeowners-report.yml)
checks both Horizon and horizon-mods on `main` daily at 07:17 UTC. Run it by hand after team permission
changes. Its summary links each file and lists the lines GitHub flagged. For an unknown owner, check
the team name, visibility and the team's own Write access to that repository. Individual members'
permissions cannot substitute for the team's access.

Only the report fails if GitHub finds errors or cannot validate a file. PRs, the merge queue, releases
and admin overrides stay independent of it.

## Self-hosted runners are offline

Some jobs require a dedicated runner with Minecraft files or a signing Mac
([ci-runners.md](ci-runners.md)). When those machines are off, those jobs wait up to a day and then fail. The
**runner watch** opens one issue, "CI: self-hosted runners are not taking jobs", within about 2 hours, listing what
is waiting, and closes it once the runners are back.

| Runner label | What waits | What to do |
| --- | --- | --- |
| `horizon-light` (bots) | Triage and claim commands, labels, overlap notes, the Mojang check | An organisation owner sets `SELF_HOSTED_CI` to `off` (Settings → Secrets and variables → Actions → Variables). Then everything runs on GitHub |
| `horizon-checks` | `verify` of pull requests ending in 0, approved forks' included | Same switch (`off` or `light`), then re-run the waiting checks. Forks' pull requests see no repository variable, so they wait for these runners |
| `horizon-game` | A deliberately requested parity job (a `run-parity` label) or a hand-started nightly/JFR run | No current repository runner advertises this label, and automatic pull-request parity no longer queues for one (`SELF_HOSTED_PARITY` unset, #21695). It isn't required: merge on `verify`, label pull requests that touch gameplay `needs-proof`, and cancel a labelled run still waiting. Once a `horizon-game` runner is registered, set `SELF_HOSTED_PARITY=true` to restore automatic pull-request parity |
| `horizon-parity-main` | parity-main's nightly run on main; no Nightly waits for it | Check the `z2-parity-main` service on z2-mini. Do not route pull requests or fork jobs to this label |
| `horizon-release` | Manual launcher builds that request the signing Mac | Use the default hosted macOS build unless Developer ID signing is required |

What keeps working without them: `verify` and merging, triage and labels (once `SELF_HOSTED_CI=off`), Kira, the
website, the mods registry and its checks, the official server.

### z2 parity-main service

`z2-parity-main` is a repository-scoped Linux runner on z2-mini. Its service user owns only the runner workspace and a
read-only copy of the imported Minecraft files. The systemd unit hides `/home`, `/root` and user runtime directories,
has no credentials from the maintainer's SSH, Bitwarden or agent-vault homes, and denies private and tailnet network
ranges. A root-owned job-start hook also rejects every repository, ref and event outside this repository's protected
`main` push, schedule and manual-dispatch paths. The runner carries only the `horizon-parity-main` label, so fork pull
requests never reach the workspace holding Mojang files even when their workflow file names the label.

When issue #21695 reports a wait, an owner checks the service and runner before re-running the latest `parity-main`
workflow. If the service is down, preserve its data directory and inspect the unit journal. Do not copy the data into a
PR workspace, add the label to `parity.yml`, or enable the runner for another repository.

What the council decides about it (which pull requests may still merge without the vanilla harnesses, and who could
host a runner with their own Minecraft) is a poll, not a rule on this page.

## Mojang republished the version

The hourly `mojang republish` workflow opens an issue "Mojang republished 26.4.1: <hash>" when Mojang changes the
version file the game is pinned to. If its text says the jars are unchanged, a pull request that pastes the snippet
from the issue into `research-lock.json` fixes it. New players can't prepare the game until a Nightly with that fix
is out, so label that pull request `release-now` (or ask the council to) once it merged.

## The mods registry (horizon-rust/horizon-mods)

- **Submissions:** follow the registry's [Submit](https://github.com/horizon-rust/horizon-mods#submit) and
  review guidance. The legacy website form cannot accept current SDK packages. For eligible files linked in a PR
  description, `stage` checks and stages them automatically; approve fork workflow runs when needed. Review the
  entry, source and checks, including security review for native mods. The registry README describes when eligible
  pack or native owner updates can publish automatically and how publication works after merge.
- **Staging exceptions:** use the registry's [manual staging procedure](https://github.com/horizon-rust/horizon-mods#staging-by-hand)
  for files the workflow cannot take; check the reviewed head and re-run checks before merging.
- **Taking a mod down:** a pull request adding it to `revoked.toml`. That file is a code-owner path, requiring
  approval from `@horizon-rust/council` (or an organisation owner). For malware, two council members act at once as an
  emergency (GOVERNANCE.md 4.6), post in #mod-log, and coordinate council/owner approval.

## Kira

Kira runs on a maintainer-hosted server and needs no contributor's machine.

- **Questions Kira can't answer** ("passed to the team") are listed in #kira-handoffs. Answer the member in their
  thread.
- **Switches anyone on staff can use:** `/kira-ai off|on` (AI answers), the triage pause.
- **Polls:** `/vote question:` (council members) starts a 24-hour poll; `/poll start` for the other kinds. The
  results are in #polls-and-decisions and in `https://mcp.playhorizon.dev/decisions.json`.
- **If Kira is down:** post in #council so a host administrator or account holder can check it.

## The official server

The server (play.playhorizon.dev) runs on its host's panel, not on the maintainer's machines, and keeps running the
engine it has. Engine updates, backups and disk clean-ups are done by people with panel access; who has it, and the
steps, are in the council's private notes. Players' reports go to #mod-chat as usual. If the server is down, a
council member tells the panel holders and the host.

## Security problems

- **Reports** come through GitHub's private vulnerability reporting ([security.md](security.md#reporting-a-security-problem)).
- **A leaked secret, a malicious pull request or mod, a hijacked account:** any two council members act at once
  (GOVERNANCE.md 4.6): label an issue `release-blocker` to stop Nightlies, `/nightly clear` the picks, close the pull
  request, take the mod down, remove the account's roles, and ask the account holder to rotate the secret. Record it
  with `/emergency` in Kira once that command exists, else in #council.

## Who to ask

- Code and merges: the Horizon Team, in #horizon-team.
- Decisions: the council, by poll.
- Accounts (GitHub organisation, Discord ownership, the home server, the server panel, domains): the account holders; the
  list is in GOVERNANCE.md section 11.
