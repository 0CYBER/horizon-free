# Installs horizon-server (docs/server.md) on Windows: the newest Horizon Nightly that Horizon's signed releases list
# offers (docs/security.md, "Signed lists"), downloaded from the hosts the list names and checked against the
# SHA-256 it pins. The list must carry a signature by a Horizon release key, checked with OpenSSL 3, which is looked
# for on the PATH and in Git for Windows (which ships it); without it nothing is installed.
#
#   irm https://raw.githubusercontent.com/horizon-rust/horizon/main/packaging/server/install.ps1 | iex
#   & ([scriptblock]::Create((irm .../install.ps1))) -Version nightly-2026-12-06-11cd443 -Dir D:\Horizon
#
# Releases go to <Dir>\releases\<version>, <Dir>\current points at the one in use, and <Dir>\bin (added to
# your PATH) holds horizon-server.cmd and horizon-prepare.cmd. The game files you prepare from your own
# Minecraft stay in <Dir>\game-files across updates. Nothing of Mojang's is downloaded. No admin rights.
param(
    [string]$Version = "latest",
    [string]$Dir = (Join-Path $env:LOCALAPPDATA "Horizon")
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

# Where the releases list is fetched: copy of horizon_addresses::DIST_BASES[0].
$Dist = "https://dl.playhorizon.dev/{tag}/{file}"
# The keys that sign Horizon's releases list, base64: copy of packaging/server/releases-list-keys.txt, the roles'
# `releases` keys (keep them in step, and install.sh's RELEASE_KEYS too).
$ReleaseKeys = @("m++JJAsVOqwwVfOArWR4yvwctB7mxJbeapvFs2ZcUfw=")
$Architecture = $env:PROCESSOR_ARCHITEW6432
if (-not $Architecture) { $Architecture = $env:PROCESSOR_ARCHITECTURE }
switch ($Architecture) {
    "AMD64" { $Assets = @("horizon-windows-x64.zip") }
    # A release without an ARM64 build installs the x64 one, which Windows runs under emulation.
    "ARM64" { $Assets = @("horizon-windows-arm64.zip", "horizon-windows-x64.zip") }
    default { throw "No Horizon release for Windows on $Architecture yet: build it from source (docs/server.md)" }
}
if ($Version -cnotmatch '^[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*$') { throw "$Version isn't a release tag" }

# The response for $Uri: its body stream and the address it finally came from.
function Open-Response([string]$Uri) {
    $Request = [Net.HttpWebRequest]::Create($Uri)
    $Request.UserAgent = "horizon-install"
    $Response = $Request.GetResponse()
    @{ Stream = $Response.GetResponseStream(); Uri = $Response.ResponseUri }
}

# $Uri into the file $Out, refused when a redirect left https or past $Max bytes, before more is written.
function Save-Capped([string]$Uri, [string]$Out, [long]$Max) {
    $Response = Open-Response $Uri
    try {
        if ($Response.Uri.Scheme -cne "https") { throw "$Uri was redirected to $($Response.Uri), which isn't https" }
        $File = [IO.File]::Create($Out)
        try {
            $Buffer = New-Object byte[] 65536
            $Total = 0
            while (($Read = $Response.Stream.Read($Buffer, 0, $Buffer.Length)) -gt 0) {
                $Total += $Read
                if ($Total -gt $Max) { throw "$Uri is larger than $Max bytes" }
                $File.Write($Buffer, 0, $Read)
            }
        } finally { $File.Dispose() }
    } finally { $Response.Stream.Dispose() }
}

# The first OpenSSL 3 on the PATH or in Git for Windows (its usr\bin and mingw64\bin), else what was found instead.
function Find-OpenSsl {
    $Candidates = @()
    $OnPath = Get-Command openssl -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($OnPath) { $Candidates += $OnPath.Source }
    $Git = Get-Command git -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Git) {
        # git.exe is in Git\cmd, Git\bin or Git\mingw64\bin.
        $Folder = Split-Path $Git.Source
        foreach ($Up in 1, 2) {
            $Folder = Split-Path $Folder
            if (-not $Folder) { break }
            foreach ($Sub in "usr\bin\openssl.exe", "mingw64\bin\openssl.exe") {
                $Path = Join-Path $Folder $Sub
                if (Test-Path -LiteralPath $Path -PathType Leaf) { $Candidates += $Path }
            }
        }
    }
    $Other = $null
    foreach ($Path in $Candidates) {
        $ErrorActionPreference = "Continue"
        $Said = (& $Path version 2>$null | Select-Object -First 1)
        if ("$Said" -match "^OpenSSL ([3-9]|[1-9][0-9])\.") { return @{ Path = $Path } }
        if (-not $Other -and $Said) { $Other = ("$Said" -split " ")[0..1] -join " " }
    }
    return @{ Path = $null; Other = $Other }
}

$OpenSsl = Find-OpenSsl
if (-not $OpenSsl.Path) {
    $Found = if ($OpenSsl.Other) { "$($OpenSsl.Other) can't check Ed25519 signatures" } else { "OpenSSL isn't installed (Git for Windows includes it)" }
    throw "$Found, and OpenSSL 3 is needed to check Horizon's signature: nothing installs unchecked."
}

$Tmp = Join-Path ([IO.Path]::GetTempPath()) ("horizon-install-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $Tmp | Out-Null
try {
    # The list is one envelope: a base64 payload and base64 Ed25519 signatures, each over
    # "horizon dist v2 releases\n" + the payload, as horizon-release-sign make-list and sign-list write them.
    $ListFile = Join-Path $Tmp "releases.json"
    Save-Capped $Dist.Replace("{tag}", "dist").Replace("{file}", "releases.json") $ListFile 4MB
    $Envelope = [IO.File]::ReadAllText($ListFile) | ConvertFrom-Json
    $Payload = [Convert]::FromBase64String($Envelope.payload)
    $Message = Join-Path $Tmp "message"
    [IO.File]::WriteAllBytes($Message, [byte[]]([Text.Encoding]::ASCII.GetBytes("horizon dist v2 releases`n") + $Payload))
    $KeyDer = Join-Path $Tmp "key.der"
    $Signature = Join-Path $Tmp "signature"
    $Signed = $false
    foreach ($Key in $ReleaseKeys) {
        # The raw 32-byte key in an Ed25519 SubjectPublicKeyInfo, the form OpenSSL reads.
        $Prefix = [byte[]](0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00)
        [IO.File]::WriteAllBytes($KeyDer, [byte[]]($Prefix + [Convert]::FromBase64String($Key)))
        foreach ($Line in @($Envelope.signatures)) {
            try { [IO.File]::WriteAllBytes($Signature, [Convert]::FromBase64String("$Line")) } catch { continue }
            $ErrorActionPreference = "Continue"
            & $OpenSsl.Path pkeyutl -verify -rawin -pubin -keyform DER -inkey $KeyDer -in $Message -sigfile $Signature 2>&1 | Out-Null
            if ($LASTEXITCODE -eq 0) { $Signed = $true }
            $ErrorActionPreference = "Stop"
        }
    }
    if (-not $Signed) {
        throw "Horizon's releases list isn't signed by a Horizon release key: not installed. The download may have been tampered with; please report it on Discord or GitHub."
    }
    $List = [Text.Encoding]::UTF8.GetString($Payload) | ConvertFrom-Json
    if ($List.format -ne 2 -or $List.role -cne "releases") { throw "Horizon's releases list isn't a format 2 releases list: not installed" }
    $Pick = { param($Entry) foreach ($Name in $Assets) { $Found = @($Entry.files) | Where-Object { $_.name -ceq $Name } | Select-Object -First 1; if ($Found) { return $Found } } }
    $Entry = $null
    if ($Version -eq "latest" -or $Version -eq "nightly") {
        # The newest Nightly with an archive for this computer (of one day's, the later listed); the moving
        # `nightly` tag is never listed.
        foreach ($Candidate in @($List.tags)) {
            if ($Candidate.tag -cmatch '^nightly-(\d{4}-\d{2}-\d{2})-[0-9a-f]+$' -and (& $Pick $Candidate)) {
                $Date = $Matches[1]
                if (-not $Entry -or $Date -ge $Best) { $Entry = $Candidate; $Best = $Date }
            }
        }
        if (-not $Entry) { throw "Horizon's releases list offers no Nightly for this computer" }
    } else {
        $Entry = @($List.tags) | Where-Object { $_.tag -ceq $Version } | Select-Object -First 1
    }
    $Item = if ($Entry) { & $Pick $Entry }
    if (-not $Item) { throw "$Version isn't in Horizon's releases list for this computer: only listed builds install" }
    $Tag = $Entry.tag
    $Asset = $Item.name
    if ("$Tag" -cnotmatch '^[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*$' -or "$Asset" -cnotmatch '^[A-Za-z0-9._@+-]+$') { throw "the list names a tag or file that isn't one: $Tag $Asset" }
    if ($Asset -ne $Assets[0]) { Write-Host "Release $Tag has no $($Assets[0]): installing $Asset (x64, under emulation)" }
    Write-Host "Release list signature OK (Horizon release key)."

    # Only a copy matching the pinned SHA-256 and size is unpacked: both must be there, well formed, first.
    $Want = "$($Item.sha256)"
    if ($Want -cnotmatch '^[0-9a-f]{64}$' -or "$($Item.size)" -cnotmatch '^[0-9]{1,15}$') {
        throw "Horizon's releases list gives $Asset no SHA-256 and size: not installed"
    }
    $Size = [long]$Item.size
    Write-Host "Downloading Horizon $Tag ($Asset)..."
    $Zip = Join-Path $Tmp $Asset
    $Got = "nothing"
    $Verified = $false
    foreach ($Base in @($List.bases)) {
        if (-not "$Base".StartsWith("https://")) { continue }
        try { Save-Capped "$Base".Replace("{tag}", $Tag).Replace("{file}", $Asset) $Zip $Size } catch { continue }
        if ((Get-Item -LiteralPath $Zip).Length -ne $Size) { continue }
        $Got = (Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLowerInvariant()
        if ($Got -ceq $Want) { $Verified = $true; break }
    }
    if (-not $Verified) {
        throw "$Asset doesn't match its SHA-256 (got $Got, expected $Want): not installed"
    }
    $Unpacked = Join-Path $Tmp "x"
    Expand-Archive -Path $Zip -DestinationPath $Unpacked
    $Server = Get-ChildItem -Path $Unpacked -Recurse -Filter "horizon-server.exe" | Select-Object -First 1
    if (-not $Server) { throw "$Asset holds no horizon-server.exe (a release from before it existed?)" }

    $Releases = Join-Path $Dir "releases"
    $GameFiles = Join-Path $Dir "game-files\horizon-client"
    $Bin = Join-Path $Dir "bin"
    New-Item -ItemType Directory -Force -Path $Releases, $GameFiles, $Bin | Out-Null
    $Target = Join-Path $Releases $Tag
    if (Test-Path $Target) { Remove-Item -Recurse -Force $Target }
    Move-Item -Path $Server.Directory.FullName -Destination $Target
    # Prepared game files live outside the release, so updates and rollbacks keep them. Junctions need no
    # admin rights, unlike symbolic links.
    $Local = Join-Path $Target ".local"
    New-Item -ItemType Directory -Force -Path $Local | Out-Null
    New-Item -ItemType Junction -Path (Join-Path $Local "horizon-client") -Target $GameFiles | Out-Null
    $Current = Join-Path $Dir "current"
    if (Test-Path $Current) { (Get-Item $Current).Delete() }
    New-Item -ItemType Junction -Path $Current -Target $Target | Out-Null
    foreach ($Tool in "horizon-server", "horizon-prepare") {
        Set-Content -Path (Join-Path $Bin "$Tool.cmd") -Encoding ASCII -Value "@`"$Current\$Tool.exe`" %*"
    }
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not (($UserPath -split ";") -contains $Bin)) {
        [Environment]::SetEnvironmentVariable("Path", ($UserPath.TrimEnd(";") + ";" + $Bin).TrimStart(";"), "User")
        Write-Host "Added $Bin to your PATH: open a new terminal to use it."
    }
    Write-Host "Installed Horizon $Tag in $Target."
    if (-not (Get-ChildItem -Path $GameFiles -ErrorAction SilentlyContinue)) {
        Write-Host "Next, prepare the game files from your own Minecraft 26.3 (it needs Java 25 and the game installed"
        Write-Host "once by the official launcher; see docs/server.md):"
        Write-Host "  horizon-prepare --prepare --server-jar C:\path\to\server.jar"
    }
    Write-Host "Then set up a server: mkdir my-server; cd my-server; horizon-server init"
} finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
