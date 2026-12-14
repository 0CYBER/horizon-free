# Windows Code Signing (SignPath Foundation)

Windows 11 Smart App Control (SAC) and Microsoft Defender SmartScreen block unsigned Windows executables (`horizon-launcher-setup.exe`, `horizon-launcher.exe`, etc., see issue #10354).

To sign Windows launcher releases without storing private keys in the repository or paying for a commercial certificate, `.github/workflows/launcher.yml` includes an opt-in **SignPath Foundation** integration that runs only on real `main` releases inside the protected `release` environment (after `build`, before `SHA256SUMS` and `minisign` signing).

## Maintainer Setup

1. Enroll the `horizon-rust` organization and `horizon-launcher` project with [SignPath Foundation](https://signpath.org/) (free for open-source projects).
2. In SignPath, create a signing policy (default slug: `release-signing`) and an artifact configuration whose root is a `<zip-file>` (matching the `unsigned-windows` workflow artifact) with nested directives for the inner archives and installers:
   - `horizon-launcher-windows-x64.zip` (`<zip-file>` containing `horizon-launcher.exe`)
   - `horizon-launcher-setup.exe` (`<pe-file>`)
   - `horizon-launcher-windows-arm64.zip` (`<zip-file>` containing `horizon-launcher.exe`) and `horizon-launcher-setup-arm64.exe` (`<pe-file>`) — configure these as optional (or wildcarded) because the `windows-arm64` build leg is `continue-on-error: true` and may be omitted on a release.
3. In GitHub repository settings:
   - **Variables:**
     - `SIGNPATH_ORGANIZATION_ID`: SignPath organization ID (leaving this unset disables Windows Authenticode signing cleanly; branch builds and dry runs never run SignPath).
     - `SIGNPATH_PROJECT_SLUG` *(optional)*: defaults to `horizon-launcher`.
     - `SIGNPATH_SIGNING_POLICY_SLUG` *(optional)*: defaults to `release-signing`.
   - **`release` environment secret:**
     - `SIGNPATH_API_TOKEN`: SignPath CI pipeline connector API token.

## Scope & Runner Requirements

- **Launcher first (`#10354`):** This integration signs the Windows launcher archives and setup installers (`horizon-launcher-windows-*.zip`, `horizon-launcher-setup*.exe`). Game binary signing (`horizon-client.exe` in the game release workflow) is a separate follow-up.
- **GitHub-hosted runner provenance:** SignPath Foundation enforces GitHub-hosted runner provenance for workflows that submit signing requests. On `main` launcher releases where macOS legs use self-hosted runners (`vars.MAC_RUNNER` / `ludovics-mac-mini`), maintainers should verify SignPath accepts the workflow provenance or split Windows signing into a GitHub-hosted-only workflow before setting `SIGNPATH_ORGANIZATION_ID`.

## Local Verification

On Windows (with the Windows SDK `signtool.exe`):

```powershell
signtool verify /pa /v horizon-launcher-setup.exe
```
