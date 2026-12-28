# Windows code signing (SignPath Foundation)

Windows 11 Smart App Control and Microsoft Defender SmartScreen block or warn about unsigned programs (#10354).
[SignPath Foundation](https://signpath.org/) signs open-source projects' Windows programs for free, and Horizon is one
of them. The private key stays with SignPath. Launcher releases are **not signed yet**: so far there is a test signing.

## Test signing

`.github/workflows/windows-signing.yml`, started by hand on `main`, publishes nothing:

1. `build` builds the x64 and ARM64 launchers as `launcher.yml` does.
2. `sign` sends both to SignPath in one request. It is the only job with SignPath's token, and runs no code from the
   repository.
3. `package` checks each file that comes back (signer, signature, version resource, architecture, `--version`) and
   puts the same file into the ZIP and the setup exe, which is the launcher under another name.

```sh
gh workflow run windows-signing.yml --ref main
```

The run's summary links the signing request. The files are the run's artifacts for three days. Their certificate is
self-signed, so Windows does not trust them: they are not for players.

## What SignPath asks for

- Every job of the run, up to the signing request, runs on a GitHub-hosted runner. `launcher.yml` tests on Blacksmith's,
  so the signing has a workflow of its own.
- The unsigned file is an artifact of that run.
- Only Horizon's own programs are signed.
- A person approves each release (`release-signing`). `test-signing` needs no approval.

## Setup

| Where | What |
| --- | --- |
| SignPath project `horizon` | Signing policies `test-signing` (self-signed certificate) and `release-signing` (`main` only; its certificate isn't issued yet) |
| Artifact configuration `windows-launcher` | A ZIP with `x64/horizon-launcher.exe` and optionally `arm64/horizon-launcher.exe`. Each must have the product name `Horizon Launcher` and the product version given as the parameter `version` (`launcher/build.rs` sets both) |
| GitHub environment `windows-signing` | Protected branches only; the secret `SIGNPATH_API_TOKEN` |

`launcher.yml` still has an older way to sign in its `sign` job. It is off, and must stay off: leave the repository
variable `SIGNPATH_ORGANIZATION_ID` unset. SignPath would refuse that run for its Blacksmith jobs.

## Checking a file

```powershell
Get-AuthenticodeSignature horizon-launcher-setup.exe | Format-List
signtool verify /pa /v horizon-launcher-setup.exe   # with the Windows SDK
```
