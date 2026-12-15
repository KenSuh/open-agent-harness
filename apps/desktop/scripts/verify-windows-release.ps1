[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Installer,
    [Parameter(Mandatory)][string] $InstalledFolder,
    [Parameter(Mandatory)][ValidatePattern('^[A-Fa-f0-9]{40}$')][string] $CertificateThumbprint,
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{40}$')][string] $Source
)

$ErrorActionPreference = 'Stop'
$CertificateThumbprint = $CertificateThumbprint.ToUpperInvariant()
$Installer = (Get-Item -LiteralPath $Installer).FullName
$expectedName = '^OAH_[0-9]+\.[0-9]+\.[0-9]+_x64-setup\.exe$'
if ((Split-Path -Leaf $Installer) -cnotmatch $expectedName) {
    throw 'Expected an OAH x64 NSIS installer.'
}

$app = Join-Path $InstalledFolder 'oah-desktop.exe'
node (Join-Path $PSScriptRoot 'native-package.mjs') $app
if ($LASTEXITCODE -ne 0) {
    throw 'The installed app failed the native package check.'
}

$files = @($Installer)
foreach ($name in @('oah-desktop.exe', 'oah.exe')) {
    $files += Join-Path $InstalledFolder $name
}
foreach ($file in $files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing release executable $file"
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $file
    if ($signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.Thumbprint -cne $CertificateThumbprint -or
        -not $signature.TimeStamperCertificate) {
        throw "Expected a trusted, timestamped signature from the release publisher for $file (status $($signature.Status))."
    }
}

$receipt = [ordered]@{
    commit = $Source
    installer = Split-Path -Leaf $Installer
    sha256 = (Get-FileHash -LiteralPath $Installer -Algorithm SHA256).Hash.ToLowerInvariant()
    certificate_thumbprint = $CertificateThumbprint
    native_only = $true
    verified = @($files | ForEach-Object { Split-Path -Leaf $_ })
}
$receipt | ConvertTo-Json | Set-Content -LiteralPath (Join-Path (Split-Path -Parent $Installer) 'windows-signing.json') -Encoding UTF8
