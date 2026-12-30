<#
.SYNOPSIS
    Updates OmenMon Reborn winget manifests from a published release tag and SHA256SUMS.txt.
.EXAMPLE
    .\packaging\winget\update-manifests.ps1 -Tag v2.0.0 -ChecksumsPath .\dist\SHA256SUMS.txt
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Tag,
    [Parameter(Mandatory = $true)]
    [string]$ChecksumsPath,
    [string]$ManifestDir = "",
    [string]$ReleaseDate = ""
)

$ErrorActionPreference = "Stop"

$trimmedTag = $Tag.Trim()
if ($trimmedTag -notmatch '^v(\d+\.\d+\.\d+)(-[0-9A-Za-z.-]+)?$') {
    throw "Invalid release tag '$trimmedTag'. Expected SemVer tag matching ^v(\d+\.\d+\.\d+)(-[0-9A-Za-z.-]+)?$."
}
$baseVersion = $Matches[1]
$fullVersion = $trimmedTag.Substring(1)
$displayVersion = "$baseVersion.0"

if ([string]::IsNullOrWhiteSpace($ManifestDir)) {
    $ManifestDir = $PSScriptRoot
}
$ManifestDir = (Resolve-Path $ManifestDir).Path

if ([string]::IsNullOrWhiteSpace($ReleaseDate)) {
    $ReleaseDate = (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd")
}
if ($ReleaseDate -notmatch '^\d{4}-\d{2}-\d{2}$') {
    throw "Invalid ReleaseDate '$ReleaseDate'. Expected YYYY-MM-DD."
}

if (-not (Test-Path -LiteralPath $ChecksumsPath)) {
    throw "SHA256SUMS.txt not found at: $ChecksumsPath"
}

$hashes = @{}
foreach ($line in (Get-Content -LiteralPath $ChecksumsPath)) {
    $trimmed = $line.Trim()
    if ([string]::IsNullOrWhiteSpace($trimmed)) { continue }
    if ($trimmed -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
        $hashes[$Matches[2].Trim()] = $Matches[1].ToUpperInvariant()
    }
}

$msiName = "OmenMon-$trimmedTag-x64.msi"
$zipName = "OmenMon-$trimmedTag-Release.zip"

if (-not $hashes.ContainsKey($msiName)) {
    throw "SHA256SUMS.txt is missing checksum entry for '$msiName'."
}
if (-not $hashes.ContainsKey($zipName)) {
    throw "SHA256SUMS.txt is missing checksum entry for '$zipName'."
}

$msiSha = $hashes[$msiName]
$zipSha = $hashes[$zipName]
$msiUrl = "https://github.com/seakyy/OmenMon-Reborn/releases/download/$trimmedTag/$msiName"
$zipUrl = "https://github.com/seakyy/OmenMon-Reborn/releases/download/$trimmedTag/$zipName"
$notesUrl = "https://github.com/seakyy/OmenMon-Reborn/releases/tag/$trimmedTag"

$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

# 1. Version manifest
$versionFile = Join-Path $ManifestDir "OmenMon.OmenMonReborn.yaml"
$versionRaw = (Get-Content -Raw -LiteralPath $versionFile) -replace '(?m)^PackageVersion:\s*.+$', "PackageVersion: $fullVersion"
[System.IO.File]::WriteAllText($versionFile, ($versionRaw -replace "`r`n", "`n"), $utf8NoBom)

# 2. Locale manifest
$localeFile = Join-Path $ManifestDir "OmenMon.OmenMonReborn.locale.en-US.yaml"
$localeRaw = Get-Content -Raw -LiteralPath $localeFile
$localeRaw = $localeRaw -replace '(?m)^PackageVersion:\s*.+$', "PackageVersion: $fullVersion"
$localeRaw = $localeRaw -replace '(?m)^ReleaseNotesUrl:\s*.+$', "ReleaseNotesUrl: $notesUrl"
[System.IO.File]::WriteAllText($localeFile, ($localeRaw -replace "`r`n", "`n"), $utf8NoBom)

# 3. Installer manifest
$installerFile = Join-Path $ManifestDir "OmenMon.OmenMonReborn.installer.yaml"
$installerRaw = Get-Content -Raw -LiteralPath $installerFile
$installerRaw = $installerRaw -replace '(?m)^PackageVersion:\s*.+$', "PackageVersion: $fullVersion"
$installerRaw = $installerRaw -replace '(?m)^ReleaseDate:\s*.+$', "ReleaseDate: $ReleaseDate"
$installerRaw = $installerRaw -replace '(?m)^(\s+DisplayVersion:\s*).+$', "`${1}$displayVersion"
$installerRaw = $installerRaw -replace '(?m)^(\s+InstallerUrl:\s*)https://github\.com/seakyy/OmenMon-Reborn/releases/download/[^/]+/OmenMon-[^/]+-x64\.msi$', "`${1}$msiUrl"
$installerRaw = $installerRaw -replace '(?m)^(\s+InstallerUrl:\s*)https://github\.com/seakyy/OmenMon-Reborn/releases/download/[^/]+/OmenMon-[^/]+-Release\.zip$', "`${1}$zipUrl"

# Replace the two InstallerSha256 lines in order (first = MSI, second = ZIP).
$script:shaIndex = 0
$script:shaValues = @($msiSha, $zipSha)
$installerRaw = [regex]::Replace(
    $installerRaw,
    '(?m)^(\s+InstallerSha256:\s*)[0-9a-fA-F]{64}$',
    {
        param($m)
        if ($script:shaIndex -lt $script:shaValues.Count) {
            $replacement = $m.Groups[1].Value + $script:shaValues[$script:shaIndex]
            $script:shaIndex++
            return $replacement
        }
        return $m.Value
    }
)
if ($script:shaIndex -ne 2) {
    throw "Expected to update 2 InstallerSha256 entries in $installerFile, updated $($script:shaIndex)."
}

[System.IO.File]::WriteAllText($installerFile, ($installerRaw -replace "`r`n", "`n"), $utf8NoBom)

Write-Host "[OK] Updated winget manifests in $ManifestDir for $trimmedTag"
Write-Host "     MSI SHA-256: $msiSha"
Write-Host "     ZIP SHA-256: $zipSha"
