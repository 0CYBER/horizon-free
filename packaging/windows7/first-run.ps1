param(
    [Parameter(Mandatory = $true)]
    [string]$InstallDir
)

$ErrorActionPreference = 'Stop'

function Show-Error([string]$Message) {
    try {
        Add-Type -AssemblyName System.Windows.Forms
        [System.Windows.Forms.MessageBox]::Show(
            $Message,
            'Horizon Setup',
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Error
        ) | Out-Null
    }
    catch {
        Write-Host $Message
    }
}

function Find-GameDirectory([string]$Path, [string]$IndexId) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    $jar = Join-Path $Path 'versions\26.4.1\26.4.1.jar'
    $index = Join-Path $Path ("assets\indexes\" + $IndexId + '.json')
    return (Test-Path -LiteralPath $jar -PathType Leaf) -and
           (Test-Path -LiteralPath $index -PathType Leaf)
}

try {
    $InstallDir = [IO.Path]::GetFullPath($InstallDir)
    $preparer = Join-Path $InstallDir 'horizon-prepare.exe'
    $facts = Join-Path $InstallDir 'horizon-facts-26.4.1.zip'
    $versionJson = Join-Path $InstallDir '26.4.1-official.json'
    $resources = Join-Path $InstallDir '.local\horizon-client\26.4.1'

    foreach ($required in @($preparer, $facts, $versionJson, (Join-Path $InstallDir 'research-lock.json'))) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
            throw "A required Horizon setup file is missing: $required"
        }
    }

    Add-Type -AssemblyName System.Web.Extensions
    $json = New-Object System.Web.Script.Serialization.JavaScriptSerializer
    $manifest = $json.DeserializeObject([IO.File]::ReadAllText($versionJson))
    if ($manifest['id'] -ne '26.4.1') {
        throw 'The bundled Mojang version manifest is not for Minecraft 26.4.1.'
    }
    $indexId = [string]$manifest['assetIndex']['id']
    if ([string]::IsNullOrWhiteSpace($indexId)) {
        throw 'The bundled Minecraft manifest does not name an asset index.'
    }

    $candidates = @(
        (Join-Path $env:APPDATA '.tlauncher\legacy\Minecraft\game'),
        (Join-Path $env:APPDATA '.minecraft'),
        (Join-Path $env:USERPROFILE 'AppData\Roaming\.minecraft')
    )
    $gameDir = $null
    foreach ($candidate in $candidates) {
        if (Find-GameDirectory $candidate $indexId) {
            $gameDir = $candidate
            break
        }
    }

    if (-not $gameDir) {
        Add-Type -AssemblyName System.Windows.Forms
        $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
        $dialog.Description = 'Select your Minecraft game folder. It must contain versions\26.4.1 and assets.'
        $dialog.ShowNewFolderButton = $false
        $dialog.SelectedPath = $env:APPDATA
        if ($dialog.ShowDialog() -ne [System.Windows.Forms.DialogResult]::OK) {
            throw 'Setup was cancelled. Run Horizon-Setup.exe again when you are ready.'
        }
        $gameDir = $dialog.SelectedPath
    }

    if (-not (Find-GameDirectory $gameDir $indexId)) {
        throw ("The selected folder does not contain Minecraft 26.4.1 and its asset index." +
               ([Environment]::NewLine) + "Expected: " + (Join-Path $gameDir 'versions\26.4.1\26.4.1.jar') +
               ([Environment]::NewLine) + "And: " + (Join-Path $gameDir ("assets\indexes\" + $indexId + '.json')))
    }

    $clientJar = Join-Path $gameDir 'versions\26.4.1\26.4.1.jar'
    $assetIndex = Join-Path $gameDir ("assets\indexes\" + $indexId + '.json')
    $assetsDir = Join-Path $gameDir 'assets'
    New-Item -ItemType Directory -Force -Path $resources | Out-Null

    Write-Host 'Assembling Horizon resources from your local Minecraft installation...'
    & $preparer assemble --facts $facts --client-jar $clientJar --asset-index $assetIndex --assets-dir $assetsDir --output $resources
    if ($LASTEXITCODE -ne 0) {
        throw "Resource assembly failed with exit code $LASTEXITCODE."
    }

    Write-Host 'Importing and verifying sound assets...'
    & $preparer sounds --root $InstallDir --minecraft-dir $gameDir --version-json $versionJson --output $resources
    if ($LASTEXITCODE -ne 0) {
        throw "Sound preparation failed with exit code $LASTEXITCODE."
    }

    Write-Host 'Checking the prepared resources...'
    & $preparer --check --root $InstallDir --output $resources
    if ($LASTEXITCODE -ne 0) {
        throw "The prepared resource check failed with exit code $LASTEXITCODE."
    }

    $playerDir = Join-Path $env:APPDATA 'Horizon\game'
    New-Item -ItemType Directory -Force -Path $playerDir | Out-Null

    $launchCmd = Join-Path $InstallDir 'Horizon.cmd'
    $launchText = @(
        '@echo off'
        'setlocal'
        'set "HORIZON_ROOT=%~dp0"'
        '"%HORIZON_ROOT%horizon-client.exe" --resources "%HORIZON_ROOT%.local\horizon-client\26.4.1" --game-dir "%APPDATA%\Horizon\game"'
        'endlocal'
    )
    [IO.File]::WriteAllLines($launchCmd, [string[]]$launchText, [Text.Encoding]::ASCII)

    $shell = New-Object -ComObject WScript.Shell
    $desktopShortcut = $shell.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Desktop')) 'Horizon.lnk'))
    $desktopShortcut.TargetPath = $launchCmd
    $desktopShortcut.WorkingDirectory = $InstallDir
    $desktopShortcut.Description = 'Play Horizon for Windows 7'
    $desktopShortcut.Save()

    $startMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Horizon'
    New-Item -ItemType Directory -Force -Path $startMenu | Out-Null
    $menuShortcut = $shell.CreateShortcut((Join-Path $startMenu 'Horizon.lnk'))
    $menuShortcut.TargetPath = $launchCmd
    $menuShortcut.WorkingDirectory = $InstallDir
    $menuShortcut.Description = 'Play Horizon for Windows 7'
    $menuShortcut.Save()

    Add-Type -AssemblyName System.Windows.Forms
    $answer = [System.Windows.Forms.MessageBox]::Show(
        ("Horizon is installed and ready." + [Environment]::NewLine + [Environment]::NewLine +
         "Your saves and settings will be kept in:" + [Environment]::NewLine + $playerDir +
         [Environment]::NewLine + [Environment]::NewLine + "Start Horizon now?"),
        'Horizon Setup',
        [System.Windows.Forms.MessageBoxButtons]::YesNo,
        [System.Windows.Forms.MessageBoxIcon]::Information
    )
    if ($answer -eq [System.Windows.Forms.DialogResult]::Yes) {
        Start-Process -FilePath $launchCmd -WorkingDirectory $InstallDir
    }

    exit 0
}
catch {
    Show-Error $_.Exception.Message
    exit 1
}
