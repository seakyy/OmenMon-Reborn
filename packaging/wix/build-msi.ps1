<#
.SYNOPSIS
    Builds the OmenMon Reborn Windows x64 MSI installer using WiX Toolset v4+.
.EXAMPLE
    .\packaging\wix\build-msi.ps1 -Version 2.0.0 -ReleaseDir target\release -OutDir dist
.EXAMPLE
    .\packaging\wix\build-msi.ps1 -Tag v2.0.0-rc1 -ReleaseDir target\release -OutDir dist
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Tag = "",
    [string]$ReleaseDir = "",
    [string]$OutDir = "",
    [string]$RepoRoot = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($RepoRoot)) {
    $RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
} else {
    $RepoRoot = (Resolve-Path $RepoRoot).Path
}

if ([string]::IsNullOrWhiteSpace($ReleaseDir)) {
    $ReleaseDir = Join-Path $RepoRoot "target\release"
}
$ReleaseDir = (Resolve-Path $ReleaseDir).Path

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "dist"
}
if (-not (Test-Path -LiteralPath $OutDir)) {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}
$OutDir = (Resolve-Path $OutDir).Path

# Resolve version from Cargo.toml if not explicitly supplied.
if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoTomlPath = Join-Path $RepoRoot "Cargo.toml"
    $cargoRaw = Get-Content -Raw -LiteralPath $cargoTomlPath
    if ($cargoRaw -notmatch '(?ms)^\[workspace\.package\]\r?\n(?:(?!^\[).)*?^\s*version\s*=\s*"([^"]+)"') {
        throw "Unable to parse [workspace.package] version from $cargoTomlPath"
    }
    $Version = $Matches[1]
}

# Windows Installer requires strictly numeric X.Y.Z[.W] ProductVersion.
$cleanBaseVersion = ($Version.Trim() -replace '^v', '') -replace '-.*$', ''
if ($cleanBaseVersion -notmatch '^\d+\.\d+\.\d+(\.\d+)?$') {
    throw "Invalid numeric version '$Version' (resolved base '$cleanBaseVersion'). Expected X.Y.Z."
}
$msiProductVersion = if ($cleanBaseVersion -match '^\d+\.\d+\.\d+$') {
    "$cleanBaseVersion.0"
} else {
    $cleanBaseVersion
}

if ([string]::IsNullOrWhiteSpace($Tag)) {
    $Tag = "v$($Version.Trim() -replace '^v', '')"
}

# Verify required build inputs before invoking WiX.
$requiredFiles = @(
    (Join-Path $ReleaseDir "omenmon-gui.exe"),
    (Join-Path $ReleaseDir "omenmon.exe"),
    (Join-Path $RepoRoot "OmenMon.xml"),
    (Join-Path $RepoRoot "LICENSE.md"),
    (Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md"),
    (Join-Path $RepoRoot "SECURITY.md"),
    (Join-Path $RepoRoot "README.md"),
    (Join-Path $RepoRoot "docs\MANUAL.md"),
    (Join-Path $RepoRoot "Resources\Icon.ico"),
    (Join-Path $RepoRoot "packaging\wix\OmenMon.wxs"),
    (Join-Path $RepoRoot "packaging\wix\cleanup-uninstall.ps1")
)
foreach ($req in $requiredFiles) {
    if (-not (Test-Path -LiteralPath $req) -or (Get-Item -LiteralPath $req).Length -eq 0) {
        throw "Required MSI input file missing or empty: $req"
    }
}

# Locate WiX v4+ CLI tool.
$wixExe = $null
$wixCmd = Get-Command "wix" -ErrorAction SilentlyContinue
if ($wixCmd) {
    $wixExe = $wixCmd.Source
} else {
    $dotnetToolWix = Join-Path $env:USERPROFILE ".dotnet\tools\wix.exe"
    if (Test-Path -LiteralPath $dotnetToolWix) {
        $wixExe = $dotnetToolWix
    }
}

if (-not $wixExe) {
    throw @"
WiX Toolset v4+ CLI ('wix') was not found on PATH or in '$env:USERPROFILE\.dotnet\tools'.
Install it once with the .NET SDK:
    dotnet tool install --global wix --version 4.0.5
Then re-run:
    .\packaging\wix\build-msi.ps1 -Version $cleanBaseVersion -Tag $Tag -ReleaseDir "$ReleaseDir" -OutDir "$OutDir"
"@
}

$wixVersionOut = (& $wixExe --version 2>&1) -join " "
Write-Host "Using WiX CLI: $wixExe ($wixVersionOut)"

$wxsPath = Join-Path $RepoRoot "packaging\wix\OmenMon.wxs"
$msiFileName = "OmenMon-$Tag-x64.msi"
$msiOutPath = Join-Path $OutDir $msiFileName
if (Test-Path -LiteralPath $msiOutPath) {
    Remove-Item -LiteralPath $msiOutPath -Force
}

$wixArgs = @(
    "build",
    "-arch", "x64",
    "-d", "ProductVersion=$msiProductVersion",
    "-d", "ReleaseDir=$ReleaseDir",
    "-d", "RepoRoot=$RepoRoot",
    "-o", $msiOutPath,
    $wxsPath
)

Write-Host "Building $msiFileName (ProductVersion=$msiProductVersion)..."
& $wixExe @wixArgs
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $msiOutPath)) {
    throw "WiX build failed with exit code $LASTEXITCODE"
}

$msiItem = Get-Item -LiteralPath $msiOutPath
if ($msiItem.Length -eq 0) {
    throw "Generated MSI is empty: $msiOutPath"
}

$msiHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $msiOutPath).Hash.ToLowerInvariant()
Write-Host "[OK] Built $msiOutPath ($($msiItem.Length) bytes, SHA-256: $msiHash)"
