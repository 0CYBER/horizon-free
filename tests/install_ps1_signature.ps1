# PURPOSE: proves packaging/server/install.ps1 installs only what Horizon's signed releases list pins
# (docs/security.md, "Signed lists").
# WHY: the first install on Windows used to trust the SHA-256 GitHub publishes, and GitHub's API no longer answers.
# REFS: tests/install_sh_signature.sh (the same cases for install.sh), crates/horizon-release-sign/src/dist.rs (the
# envelope signed here).
# LOGS: prints one ok/FAIL line per case; exit 1 when any case fails.
# READS-BY: tests/test_install_ps1_signature.py (unittest wrapper), by hand: pwsh -File tests/install_ps1_signature.ps1
# ENDS-WHEN: it ends by itself; leaves nothing outside its own temporary folder.
# Windows only, Windows PowerShell 5.1 or PowerShell 7. Needs OpenSSL 3 (to sign the throwaway releases); skips
# (exit 77) without it. Invoke-WebRequest is replaced by a fake that serves local files, and the user's PATH is never
# written, so nothing touches the network or the account.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$Root = Split-Path -Parent $PSScriptRoot
$Installer = Join-Path $Root "packaging\server\install.ps1"

function Find-TestOpenSsl {
    $Paths = @()
    $OnPath = Get-Command openssl -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($OnPath) { $Paths += $OnPath.Source }
    $Git = Get-Command git -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Git) { $Paths += Join-Path (Split-Path (Split-Path $Git.Source)) "usr\bin\openssl.exe" }
    foreach ($Path in $Paths) {
        if (-not (Test-Path -LiteralPath $Path)) { continue }
        if ("$(& $Path version 2>$null)" -match "^OpenSSL [3-9]\.") { return $Path }
    }
    return $null
}
$Ssl = Find-TestOpenSsl
if (-not $Ssl) { Write-Output "skip: OpenSSL 3 needed"; exit 77 }

$W = Join-Path ([IO.Path]::GetTempPath()) ("horizon-ps1-test-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $W | Out-Null
# The installer always picks the x64 archive, the one these releases hold, whatever this machine is.
$env:PROCESSOR_ARCHITECTURE = "AMD64"
$env:PROCESSOR_ARCHITEW6432 = $null
$SavedPath = $env:PATH
$Asset = "horizon-windows-x64.zip"
$script:Fails = 0

# The user's PATH stays as it is: the copies of install.ps1 write through this class instead of [Environment].
Add-Type -TypeDefinition @"
public static class FakeEnvironment {
    public static string GetEnvironmentVariable(string name, string scope) { return ""; }
    public static void SetEnvironmentVariable(string name, string value, string scope) { }
}
"@

# The fake transport under install.ps1's Save-Capped: https://<host>/<tag>/<file> is hosts\<host>\<tag>\<file>. A
# host named in $global:Downgraded answers its archives from an http address, as a redirect off https would.
function Open-Response([string]$Uri) {
    $Source = Join-Path (Join-Path $W "hosts") ($Uri -replace '^https://', '' -replace '/', '\')
    $global:Asked++
    if (-not (Test-Path -LiteralPath $Source)) { throw "404 $Uri" }
    $Final = $Uri
    if ($global:Downgraded -and $Uri.StartsWith("https://$($global:Downgraded)/") -and $Uri -notmatch '/dist/') {
        $Final = $Uri -replace '^https:', 'http:'
    }
    @{ Stream = [IO.File]::OpenRead($Source); Uri = [Uri]$Final }
}

function Write-Ascii([string]$Path, [string]$Text) { [IO.File]::WriteAllText($Path, $Text, [Text.Encoding]::ASCII) }
function Get-Sha([string]$Path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant() }
function Get-Host([string]$Name) { $Dir = Join-Path (Join-Path $W "hosts") $Name; New-Item -ItemType Directory -Force -Path $Dir | Out-Null; $Dir }

# Keys: the release key install.ps1 is given, and one it doesn't trust.
function New-Key([string]$Name) {
    $Key = Join-Path $W "$Name.key"
    & $Ssl genpkey -algorithm ed25519 -outform DER -out $Key
    & $Ssl pkey -inform DER -in $Key -pubout -outform DER -out "$Key.pub"
    $Pub = [IO.File]::ReadAllBytes("$Key.pub")
    [Convert]::ToBase64String($Pub[($Pub.Length - 32)..($Pub.Length - 1)])
}

# A zip holding horizon-server.exe under hosts\<host>\<tag>\.
function New-Archive([string]$HostName, [string]$Tag) {
    $Src = Join-Path $W "src\$Tag\horizon-server-x"
    New-Item -ItemType Directory -Force -Path $Src | Out-Null
    Write-Ascii (Join-Path $Src "horizon-server.exe") $Tag
    $Dir = Join-Path (Get-Host $HostName) $Tag; New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    Compress-Archive -Force -Path $Src -DestinationPath (Join-Path $Dir $Asset)
}

# The releases list offering Tags (each with this computer's archive, pinned from the primary host), signed with the
# keys named for Kind, onto the primary host.
# With -NoSha the archive's entry carries no sha256; -Pad adds to the size it pins.
function Publish([string[]]$Tags, [string[]]$Signers = @("good"), [string]$Kind = "releases", [int]$Format = 2, [string]$Role = "releases", [switch]$NoSha, [int]$Pad = 0) {
    $Entries = foreach ($Tag in $Tags) {
        $Path = Join-Path (Get-Host "one.test") "$Tag\$Asset"
        $File = [ordered]@{ name = $Asset; sha256 = (Get-Sha $Path); size = (Get-Item -LiteralPath $Path).Length + $Pad }
        if ($NoSha) { $File.Remove("sha256") }
        [ordered]@{ tag = $Tag; title = $Tag; sums = ("0" * 64); files = @($File) }
    }
    # The newest-dated Nightly has no archive for this computer, so it is never the newest one installed.
    $Linux = [ordered]@{ name = "horizon-server-linux-x86_64.tar.gz"; sha256 = ("0" * 64); size = 1 }
    $Entries = @($Entries) + [ordered]@{ tag = "nightly-2099-01-01-0000000"; title = "x"; sums = ("0" * 64); files = @($Linux) }
    $Payload = [ordered]@{ format = $Format; role = $Role; epoch = 1; seq = 1; issued_at = "2026-12-07"
        tags = @($Entries); objects = @{}; bases = @("https://one.test/{tag}/{file}", "https://two.test/{tag}/{file}") }
    $Bytes = [Text.Encoding]::UTF8.GetBytes(($Payload | ConvertTo-Json -Depth 8))
    $Message = Join-Path $W "message"
    [IO.File]::WriteAllBytes($Message, [byte[]]([Text.Encoding]::ASCII.GetBytes("horizon dist v2 $Kind`n") + $Bytes))
    $Signatures = foreach ($Signer in $Signers) {
        & $Ssl pkeyutl -sign -rawin -inkey (Join-Path $W "$Signer.key") -keyform DER -in $Message -out (Join-Path $W "sig.bin")
        [Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path $W "sig.bin")))
    }
    $Dist = Join-Path (Get-Host "one.test") "dist"; New-Item -ItemType Directory -Force -Path $Dist | Out-Null
    $Envelope = [ordered]@{ payload = [Convert]::ToBase64String($Bytes); signatures = @($Signatures) }
    Write-Ascii (Join-Path $Dist "releases.json") ($Envelope | ConvertTo-Json)
    $script:Payload = $Bytes
}

# install.ps1 with the throwaway public key in place of the release key, the test host, and the fake environment.
function Set-Installer([string]$Key) {
    $Text = [IO.File]::ReadAllText($Installer)
    $Patched = $Text -replace '(?m)^\$ReleaseKeys = .*$', "`$ReleaseKeys = @(`"$Key`")" -replace '(?m)^\$Dist = .*$', '$Dist = "https://one.test/{tag}/{file}"' -replace '\[Environment\]::', '[FakeEnvironment]::' -replace '(?m)^function Open-Response\b', 'function Unused-Response'
    if (-not $Patched.Contains($Key) -or -not $Patched.Contains("one.test") -or $Patched.Contains("[Environment]::") -or -not $Patched.Contains("function Unused-Response")) { throw "could not patch install.ps1" }
    Write-Ascii (Join-Path $W "install.ps1") $Patched
}

# Runs the patched install.ps1 into a fresh folder with PATH set to Path; returns @{ Ok; Out; Dir }.
function Invoke-Case([string]$Name, [string]$Path, [hashtable]$Arguments = @{}) {
    $Dir = Join-Path $W "case\$Name"
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    $env:PATH = $Path
    $global:Asked = 0
    $Ok = $true
    $Out = try {
        & (Join-Path $W "install.ps1") -Dir (Join-Path $Dir "inst") @Arguments 6>&1 | Out-String
    } catch { $Ok = $false; $_.Exception.Message }
    $env:PATH = $SavedPath
    @{ Ok = $Ok; Out = "$Out"; Dir = $Dir }
}

function Test-Case([string]$Name, [bool]$WantOk, [string]$Pattern, $Result) {
    if ($Result.Ok -eq $WantOk -and (-not $Pattern -or $Result.Out.Contains($Pattern))) {
        Write-Output "ok   $Name"
    } else {
        Write-Output "FAIL $Name (installed: $($Result.Ok), wanted $WantOk, pattern '$Pattern')"
        Write-Output (($Result.Out -split "`n" | ForEach-Object { "     $_" }) -join "`n")
        $script:Fails++
    }
}
function Test-That([string]$Name, [bool]$Condition) {
    if (-not $Condition) { Write-Output "FAIL $Name"; $script:Fails++ }
}
# The tag the case installed, from its horizon-server.exe (which holds it), or nothing.
function Get-Installed($Result) {
    $Exe = Join-Path $Result.Dir "inst\current\horizon-server.exe"
    if (Test-Path -LiteralPath $Exe) { [IO.File]::ReadAllText($Exe) }
}

try {
    # The cases get the OpenSSL 3 found above, alone on their PATH.
    $P = Split-Path $Ssl
    $Empty = Join-Path $W "empty"; New-Item -ItemType Directory -Path $Empty | Out-Null
    $Good = New-Key "good"; $null = New-Key "other"
    Set-Installer $Good
    $Old = "nightly-2026-12-05-0123456"; $New = "nightly-2026-12-06-89abcde"; $Later = "nightly-2026-12-06-fedcba9"
    # A later-dated tag that is not a Nightly ("preview-" is as long as "nightly-") is never the newest Nightly.
    foreach ($Tag in "v0.2.97", $Old, $New, $Later, "preview-2099-01-01-0000000") { New-Archive "one.test" $Tag }

    # 1. The newest listed Nightly: of one day's two the later; never a release tag.
    Publish @("v0.2.97", $Old, $New, $Later, "preview-2099-01-01-0000000")
    $r = Invoke-Case "newest" $P; Test-Case "the newest listed Nightly installs" $true "Release list signature OK" $r
    Test-That "installed $(Get-Installed $r), not $Later" ((Get-Installed $r) -eq $Later)

    # 2. A listed tag by name; an unlisted one is refused.
    $r = Invoke-Case "listed" $P @{ Version = $Old }; Test-Case "a listed older Nightly installs by name" $true "Downloading Horizon $Old " $r
    Test-That "$Old not installed" ((Get-Installed $r) -eq $Old)
    $r = Invoke-Case "unlisted" $P @{ Version = "nightly-2026-11-01-1111111" }; Test-Case "an unlisted tag is refused" $false "isn't in Horizon's releases list" $r
    $r = Invoke-Case "url" $P @{ Version = "v1/../x" }; Test-Case "a version that isn't a tag is refused" $false "isn't a release tag" $r
    $r = Invoke-Case "dots" $P @{ Version = ".." }; Test-Case "a version starting with a dot is refused" $false "isn't a release tag" $r
    $r = Invoke-Case "empty" $P @{ Version = "" }; Test-Case "an empty version is refused" $false "isn't a release tag" $r

    # 3. Tampering: a payload changed after signing, a key install.ps1 doesn't trust, another kind's prefix.
    $ListFile = Join-Path (Get-Host "one.test") "dist\releases.json"
    Publish @($Old); $Signed = [IO.File]::ReadAllText($ListFile); $OldPayload = [Convert]::ToBase64String($script:Payload)
    Publish @($Later) @(); $NewPayload = [Convert]::ToBase64String($script:Payload)
    Write-Ascii $ListFile $Signed.Replace($OldPayload, $NewPayload)
    $r = Invoke-Case "tampered" $P; Test-Case "a payload changed after signing is refused" $false "isn't signed by a Horizon release key" $r
    Test-That "a tampered list installed something" (-not (Get-Installed $r))
    Publish @($Old) @("other")
    $r = Invoke-Case "wrongkey" $P; Test-Case "a list signed by another key is refused" $false "isn't signed by a Horizon release key" $r
    Publish @($Old) @("good") "registry"
    $r = Invoke-Case "prefix" $P; Test-Case "a signature for another kind of list is refused" $false "isn't signed by a Horizon release key" $r
    Publish @($Old) @("other", "good")
    $r = Invoke-Case "twosigs" $P; Test-Case "one trusted signature among others is enough" $true "Downloading Horizon $Old " $r
    # The signed header must say what the list is: format 2, for releases.
    Publish @($Old) -Format 1
    $r = Invoke-Case "format" $P; Test-Case "a signed list of another format is refused" $false "isn't a format 2 releases list" $r
    Publish @($Old) -Role "registry"
    $r = Invoke-Case "role" $P; Test-Case "a signed list for another role is refused" $false "isn't a format 2 releases list" $r
    # A list past 4 MiB is refused as it streams in.
    Publish @($Old)
    [IO.File]::AppendAllText($ListFile, (" " * 4300000))
    $r = Invoke-Case "huge" $P; Test-Case "a list larger than 4 MiB is refused" $false "is larger than" $r
    # An archive that a redirect took off https is refused, however right its bytes.
    Publish @($Old)
    $global:Downgraded = "one.test"
    $r = Invoke-Case "downgraded" $P; Test-Case "an archive from an http address is refused" $false "doesn't match its SHA-256" $r
    $global:Downgraded = $null
    foreach ($Case in "format", "role", "huge", "downgraded") {
        Test-That "the $Case case installed something" (-not (Get-Installed @{ Dir = (Join-Path $W "case\$Case") }))
    }

    # 4. The archive: a wrong copy on the first host is passed over for the second's; wrong everywhere is refused.
    Publish @($New)
    $Second = Join-Path (Get-Host "two.test") $New; New-Item -ItemType Directory -Force -Path $Second | Out-Null
    Copy-Item -LiteralPath (Join-Path (Get-Host "one.test") "$New\$Asset") -Destination $Second
    # The same size as the pinned archive, so only its SHA-256 tells it apart.
    $Wrong = Join-Path (Get-Host "one.test") "$New\$Asset"
    $Bytes = [IO.File]::ReadAllBytes($Wrong); $Bytes[0] = $Bytes[0] -bxor 1; [IO.File]::WriteAllBytes($Wrong, $Bytes)
    $r = Invoke-Case "fallback" $P; Test-Case "a wrong copy is passed over for the next host's" $true "Downloading Horizon $New " $r
    Test-That "the second host's copy wasn't installed" ((Get-Installed $r) -eq $New)
    Add-Content -LiteralPath (Join-Path $Second $Asset) -Value "x"
    $r = Invoke-Case "badarchive" $P; Test-Case "an archive that matches no pin is refused" $false "doesn't match its SHA-256" $r
    Test-That "a tampered archive was installed" (-not (Get-Installed $r))

    # 4b. A file the list gives no SHA-256, at a size no copy has: nothing is unpacked, though every copy is a
    # whole archive.
    Publish @($Old) -NoSha -Pad 10
    $r = Invoke-Case "nosha" $P @{ Version = $Old }; Test-Case "a file the list gives no SHA-256 is refused" $false "no SHA-256" $r
    Test-That "a file with no SHA-256 was installed" (-not (Get-Installed $r))
    Publish @($Old) -Pad 10
    $r = Invoke-Case "shortcopy" $P @{ Version = $Old }; Test-Case "a copy shorter than the pinned size is refused" $false "doesn't match its SHA-256" $r
    Test-That "a copy of the wrong size was installed" (-not (Get-Installed $r))

    # 5. Without OpenSSL 3 nothing is installed: none at all, OpenSSL 1.1, LibreSSL.
    Publish @($Old)
    $r = Invoke-Case "nossl" $Empty; Test-Case "no OpenSSL: refused" $false "OpenSSL 3 is needed" $r
    Test-That "fetched before refusing without OpenSSL" ($global:Asked -eq 0)
    foreach ($v in "OpenSSL 1.1.1w  11 Sep 2023", "LibreSSL 3.3.6") {
        $Bin = Join-Path $W ("old-" + $v.Split(" ")[0]); New-Item -ItemType Directory -Path $Bin | Out-Null
        Write-Ascii (Join-Path $Bin "openssl.cmd") "@echo $v`r`n"
        $r = Invoke-Case ("old-" + $v.Split(" ")[0]) $Bin; Test-Case "$($v.Split(' ')[0]): refused" $false "can't check Ed25519" $r
        Test-That "fetched before refusing without OpenSSL 3" ($global:Asked -eq 0)
        Test-That "installed without OpenSSL 3" (-not (Get-Installed $r))
    }

    # 6. OpenSSL found in Git for Windows, not on the PATH: git.exe in Git\cmd, OpenSSL in Git\usr\bin (or
    # Git\mingw64\bin). Only when this machine's OpenSSL is such a copy, which the fake Git folder links to.
    $Up = Split-Path $P
    if ((Split-Path $P -Leaf) -eq "bin" -and (Split-Path $Up -Leaf) -in "usr", "mingw64") {
        $GitDir = Join-Path $W "Git"; New-Item -ItemType Directory -Path (Join-Path $GitDir "cmd") | Out-Null
        Write-Ascii (Join-Path $GitDir "cmd\git.exe") ""
        New-Item -ItemType Junction -Path (Join-Path $GitDir (Split-Path $Up -Leaf)) -Target $Up | Out-Null
        $r = Invoke-Case "git" (Join-Path $GitDir "cmd"); Test-Case "OpenSSL from Git for Windows checks the signature" $true "Release list signature OK" $r
        (Get-Item (Join-Path $GitDir (Split-Path $Up -Leaf))).Delete()
    } else {
        Write-Output "skip OpenSSL from Git for Windows (this OpenSSL isn't Git's)"
    }
} finally {
    $env:PATH = $SavedPath
    Remove-Item -Recurse -Force $W -ErrorAction SilentlyContinue
}

Write-Output "$($script:Fails) case(s) failed"
if ($script:Fails -ne 0) { exit 1 }
exit 0
