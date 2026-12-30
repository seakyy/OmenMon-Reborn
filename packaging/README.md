# OmenMon Reborn — Packaging & Release Engineering

This directory contains the enterprise packaging, installer, SBOM, and Windows Package Manager (`winget`) artifacts for **OmenMon Reborn (Rust v2.0.0+)**.

## Directory Layout

| Path | Purpose |
|---|---|
| `packaging/wix/OmenMon.wxs` | WiX v4 per-machine x64 MSI installer definition (`Program Files\OmenMon`, Start Menu shortcut, optional Machine `PATH` feature, elevated uninstall cleanup). |
| `packaging/wix/cleanup-uninstall.ps1` | Elevated deferred uninstall cleanup script that stops a running GUI cleanly and removes `OmenMon` Scheduled Tasks and `root\subscription` permanent WMI consumers. |
| `packaging/wix/build-msi.ps1` | Reproducible PowerShell build script producing `OmenMon-<tag>-x64.msi`. |
| `packaging/sbom/generate-sbom.py` | Deterministic CycloneDX 1.5 JSON SBOM generator (`OmenMon-<tag>-sbom.cdx.json`) using `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc`. |
| `packaging/winget/` | Ready-to-submit `winget` 1.6+ multi-file manifests (`OmenMon.OmenMonReborn`) covering both the WiX MSI and Portable ZIP packages, plus `update-manifests.ps1`. |

## Building the WiX v4 MSI Locally

### Prerequisites
- Built release binaries in `target\release\` (`cargo build --release --locked --workspace`).
- .NET SDK with WiX v4 CLI installed globally:
  ```powershell
  dotnet tool install --global wix --version 4.0.5
  ```

### Build Command
```powershell
.\packaging\wix\build-msi.ps1 -Version 2.0.0 -Tag v2.0.0 -ReleaseDir target\release -OutDir dist
```

### Silent Enterprise Installation & Uninstallation
```powershell
# Standard silent per-machine install (installs to Program Files\OmenMon + adds CLI to PATH)
msiexec /i OmenMon-v2.0.0-x64.msi /qn /l*v OmenMon-install.log

# Silent install without modifying Machine PATH
msiexec /i OmenMon-v2.0.0-x64.msi /qn ADDLOCAL=MainFeature

# Silent uninstall (cleanly removes Scheduled Tasks & WMI subscriptions)
msiexec /x OmenMon-v2.0.0-x64.msi /qn /l*v OmenMon-uninstall.log
```

## Generating the CycloneDX 1.5 SBOM Locally

```powershell
python .\packaging\sbom\generate-sbom.py --version 2.0.0 --output dist\OmenMon-v2.0.0-sbom.cdx.json
```

## Updating `winget` Manifests for a New Release

After `.github/workflows/release.yml` publishes a GitHub Release with `SHA256SUMS.txt`:

```powershell
.\packaging\winget\update-manifests.ps1 -Tag v2.0.0 -ChecksumsPath .\SHA256SUMS.txt
```

Validate with `winget validate --manifest .\packaging\winget\` before submitting a PR to `microsoft/winget-pkgs`.
