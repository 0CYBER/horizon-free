<#
Checks a Windows launcher before and after SignPath signs it (.github/workflows/windows-signing.yml): its version
resource is what SignPath's artifact configuration asks for, and it starts as this version. With -Signer, also that
its Authenticode signature is valid and from a certificate with that subject. -TestThumbprint names the self-signed
test certificate, which Windows doesn't trust: this computer then trusts it from here on, so only for a runner that is
thrown away.
#>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Version,
    [string] $Signer,
    [string] $TestThumbprint
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path

function Assert-Equal($what, $actual, $expected) {
    if ($actual -cne $expected) { throw "${what}: expected '$expected', found '$actual'" }
    Write-Host "${what}: $actual"
}

$info = (Get-Item $Exe).VersionInfo
Assert-Equal 'ProductName' $info.ProductName 'Horizon Launcher'
Assert-Equal 'FileDescription' $info.FileDescription 'Horizon Launcher'
Assert-Equal 'ProductVersion' $info.ProductVersion $Version
Assert-Equal 'FileVersion' $info.FileVersion $Version
$number = '{0}.{1}.{2}' -f $info.ProductMajorPart, $info.ProductMinorPart, $info.ProductBuildPart
Assert-Equal 'numeric version' $number ($Version -split '[-+]')[0]

if ($Signer) {
    $certificate = (Get-AuthenticodeSignature $Exe).SignerCertificate
    if (-not $certificate) { throw 'not signed' }
    Write-Host "signed by $($certificate.Subject), $($certificate.Thumbprint), until $($certificate.NotAfter)"
    Assert-Equal 'signer' $certificate.Subject $Signer
    if ($TestThumbprint) {
        Assert-Equal 'thumbprint' $certificate.Thumbprint $TestThumbprint
        $store = [Security.Cryptography.X509Certificates.X509Store]::new('Root', 'LocalMachine')
        $store.Open('ReadWrite')
        $store.Add($certificate)
        $store.Close()
    }
    $signature = Get-AuthenticodeSignature $Exe
    Write-Host $signature.StatusMessage
    Assert-Equal 'signature' "$($signature.Status)" 'Valid'
}

# Last: nothing runs before its signature was checked.
Assert-Equal '--version' (& $Exe --version | Out-String).Trim() "horizon-launcher $Version"
