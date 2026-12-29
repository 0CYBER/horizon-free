# Windows 7 release process

This folder and .github/workflows/windows7-release.yml produce the per-user Windows 7 x64 installer.

## What the release contains

The release publishes:

- Horizon-Setup.exe: the end-user installer.
- README-FIRST-RUN.txt: first-run requirements and troubleshooting.
- SHA256SUMS.txt: SHA-256 checksums for every published file.
- The standalone client, preparer, Windows 7 combase.dll shim, pinned research-lock.json, the official 26.4.1 version manifest and the horizon-facts-26.4.1.zip used by the installer.

The installer does not contain Mojang's client/server JARs, textures, sounds or other game assets. A player must already have Minecraft Java Edition 26.4.1 installed and started once in a compatible launcher. On first run, setup locates the launcher's versions/ and assets/ directories, assembles Horizon's resources from the player's own files, verifies the result, and creates a Desktop and Start Menu shortcut.

## Test a branch build

1. Open Actions → Windows 7 release.
2. Select Run workflow and choose the branch to test.
3. A manual run builds the package and uploads horizon-windows7-x64-release as an Actions artifact. It does not create a GitHub Release.

The workflow has separate jobs for the pinned facts preparation and the Windows 7 x64 client build. The facts archive is transferred between jobs as a short-lived artifact; its SHA-256 is checked again before the installer is built.

## Publish a version

After merging the tested changes into main:

1. Create a tag on the exact main commit to publish, for example win7-v0.1.0.
2. Push the tag.
3. The Windows 7 release workflow builds the facts and Windows 7 binaries, builds Horizon-Setup.exe, writes SHA256SUMS.txt, and creates the GitHub Release for that tag.

Do not reuse a published tag. Increment the version for each new release.

## Build contents and licensing

The facts archive contains computed Horizon preparation tables only. It must not be used to redistribute Minecraft code, JARs, textures, sounds or assets. The upstream project documents that public distribution of prepared facts is a maintainer decision; review that policy before publishing a public release containing the facts archive.

The Windows binaries are an unofficial community build, not affiliated with Mojang or Microsoft. The installer is currently unsigned, so Windows may display an unknown-publisher warning. Download it only from this repository's Releases.

## Important implementation details

- Target: x86_64-win7-windows-msvc.
- The build uses YY-Thunks and the local combase.dll compatibility shim.
- The workflow checks both executables for a list of known Windows APIs unavailable on Windows 7.
- Resource generation uses Java 25 only on the GitHub Actions runner. End users do not need Java 25 because the prepared facts are included.
- First-run setup uses Windows PowerShell 2-compatible APIs and the Windows Forms folder picker when it cannot find a standard Minecraft folder.
- Saves and settings are kept separately at %APPDATA%\Horizon\game; uninstalling Horizon does not remove that folder.
