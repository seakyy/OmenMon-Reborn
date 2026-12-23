# CLAUDE.md

Guidance for Claude Code when working in this repository.

## Project at a glance

**OmenMon-Reborn** — Windows tray + CLI utility for monitoring and controlling HP Omen / Victus laptop hardware (fans, BIOS, EC, keyboard backlight). Fork of the original OmenMon, maintained by @seakyy.

- **Main project:** .NET Framework 4.8, C# 11, WinForms, x64 only, zero external NuGet
- **Tests:** `Tests/OmenMon.Tests` — .NET 8 SDK-style, xUnit
- **Kernel access:** PawnIO (Microsoft-signed) via `Driver/PawnIo.cs`, NOT WinRing0 (migrated in v1.4.0)
- **Entry point:** `App/App.cs` — GUI (no args), CLI (most flags), headless task (`-run <name>`)

## Working in this repo

When the user asks for non-trivial work in this repo, **invoke the `omenmon` skill** (`/omenmon`) to load the senior-engineer knowledge base — architecture map, known-quirky models, conventions, footguns. It's at `~/.claude/skills/omenmon/SKILL.md`.

For one-shot questions (file lookups, single-line tweaks), the skill is overkill — just answer directly.

## House rules (apply always, skill or no skill)

1. **Verify before asserting.** Names, line numbers, and structure drift. Grep/read the live file before recommending a change.
2. **No telemetry.** Diagnostics are user-pasted Markdown only. Never propose phone-home, auto-upload, or analytics.
3. **Hardware safety > cleverness.** EC writes can require a reboot to recover (8C30 100%-fan lock is the canonical example). Prefer read-only probes; prefer `OmenMon.xml` `<Model>` entries over C# changes when adding hardware support.
4. **Graceful degradation is the style.** Driver/Config init swallow exceptions and continue with safe defaults. Don't "fix" this pattern.
5. **No new NuGet deps without explicit justification.** Main project keeps a clean System.* + WMI + PawnIO P/Invoke surface.
6. **No async/await.** Synchronous I/O is sufficient at this scale and is the existing style.

## Canonical documents (consult before guessing)

| Topic | Document |
|---|---|
| Release flow, version bumps, CI quirks | `docs/RELEASING.md` |
| Why PawnIO, signing model, EC mutex coordination | `Resources/PAWN_BUILD.md` |
| Recent changes & rationale for guard clauses | `CHANGELOG.md` |
| User-facing feature docs, model coverage | `wiki/` |

## Build & test (quick reference)

```bash
# Release build (requires Resources/LpcACPIEC.bin present)
"/c/Program Files/Microsoft Visual Studio/2022/Enterprise/MSBuild/Current/Bin/MSBuild.exe" \
  -m -noLogo -restore -p:Configuration=Release -t:Rebuild OmenMon.sln

# Tests (after build)
"/c/Program Files/dotnet/dotnet" test Tests/OmenMon.Tests/OmenMon.Tests.csproj \
  -c Release --nologo --no-build
```

Full prerequisites, version-bump rules, and release runbook live in `docs/RELEASING.md`.

## What changes go where

| Goal | Where to edit |
|---|---|
| Support a new laptop model | `OmenMon.xml` `<Models>` block (decimal register values), not C# |
| Add a new IOCTL / EC operation | `Driver/PawnIo.cs` (new `FnFoo` const + `Execute` call), keep `Ring0.cs` API stable |
| Add a CLI verb | New `App/Cli/CliOp<Verb>.cs`, register in `CliOp.cs` |
| Add a tray menu item | `App/Gui/GuiMenu.cs` |
| Tweak diagnostics output | `App/Cli/CliOpDiag.cs` (Markdown shape) or `Library/EcTrace.cs` (ring buffer) |
| Change release automation | `.github/workflows/*.yml` — see `docs/RELEASING.md` for the workflow map |
