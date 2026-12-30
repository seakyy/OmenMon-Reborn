#!/usr/bin/env python3
"""Deterministic CycloneDX 1.5 JSON SBOM generator for OmenMon Reborn (Windows x64).

Reads `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc --format-version 1`
and emits a reproducible CycloneDX 1.5 JSON Software Bill of Materials including:
  - Root application component (OmenMon Reborn, GPL-3.0-only distribution)
  - All resolved Windows x64 Cargo packages with PURLs, licenses, and dependency graph
  - Embedded non-Cargo third-party assets (LpcACPIEC.bin, IoMon.ttf, Lucide icons)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import subprocess
import sys
import uuid
from typing import Any


NAMESPACE_UUID = uuid.UUID("7f3f0c86-6a9c-4e1a-b9a8-2c51f4d9e8a1")


def deterministic_urn(seed: str) -> str:
    return f"urn:uuid:{uuid.uuid5(NAMESPACE_UUID, seed)}"


def sha256_file(path: pathlib.Path) -> str | None:
    if not path.is_file():
        return None
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def cargo_purl(name: str, version: str) -> str:
    return f"pkg:cargo/{name}@{version}"


def normalize_licenses(license_expr: str | None) -> list[dict[str, Any]]:
    if not license_expr or not license_expr.strip():
        return []
    expr = license_expr.strip()
    # Normalize legacy slash expressions (e.g. "MIT/Apache-2.0") into valid SPDX OR syntax.
    if "/" in expr and " OR " not in expr and " AND " not in expr:
        expr = " OR ".join(part.strip() for part in expr.split("/") if part.strip())
    return [{"expression": expr}]


def build_sbom(repo_root: pathlib.Path, version_override: str | None) -> dict[str, Any]:
    cmd = [
        "cargo",
        "metadata",
        "--locked",
        "--filter-platform",
        "x86_64-pc-windows-msvc",
        "--format-version",
        "1",
    ]
    proc = subprocess.run(
        cmd,
        cwd=str(repo_root),
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    meta = json.loads(proc.stdout)

    packages = meta.get("packages", [])
    resolve = meta.get("resolve") or {}
    nodes = resolve.get("nodes", [])
    workspace_members = set(meta.get("workspace_members", []))

    pkg_by_id: dict[str, dict[str, Any]] = {p["id"]: p for p in packages}

    # Determine release version from workspace root crate if not overridden.
    detected_version = version_override
    if not detected_version:
        for pid in sorted(workspace_members):
            if pid in pkg_by_id:
                detected_version = pkg_by_id[pid]["version"]
                break
    if not detected_version:
        detected_version = "2.0.0"

    root_bom_ref = f"pkg:github/seakyy/OmenMon-Reborn@{detected_version}"

    components: list[dict[str, Any]] = []
    bom_ref_by_pkg_id: dict[str, str] = {}

    for pkg in sorted(packages, key=lambda p: (p["name"].lower(), p["version"], p["id"])):
        name = pkg["name"]
        ver = pkg["version"]
        purl = cargo_purl(name, ver)
        bom_ref = purl
        if bom_ref in bom_ref_by_pkg_id.values():
            bom_ref = f"{purl}?id={hashlib.sha256(pkg['id'].encode('utf-8')).hexdigest()[:8]}"
        bom_ref_by_pkg_id[pkg["id"]] = bom_ref

        is_workspace = pkg["id"] in workspace_members
        comp: dict[str, Any] = {
            "type": "application" if is_workspace and name in ("omenmon-cli", "omenmon-gui") else "library",
            "bom-ref": bom_ref,
            "name": name,
            "version": ver,
            "purl": purl,
        }

        licenses = normalize_licenses(pkg.get("license"))
        if licenses:
            comp["licenses"] = licenses

        description = pkg.get("description")
        if description:
            comp["description"] = " ".join(str(description).split())

        ext_refs: list[dict[str, str]] = []
        if pkg.get("repository"):
            ext_refs.append({"type": "vcs", "url": pkg["repository"]})
        if pkg.get("homepage"):
            ext_refs.append({"type": "website", "url": pkg["homepage"]})
        if ext_refs:
            comp["externalReferences"] = ext_refs

        components.append(comp)

    # Embedded non-Cargo third-party assets shipped inside the binaries.
    pawnio_blob = repo_root / "Resources" / "LpcACPIEC.bin"
    pawnio_hash = sha256_file(pawnio_blob)
    pawnio_comp: dict[str, Any] = {
        "type": "file",
        "bom-ref": "asset:Resources/LpcACPIEC.bin",
        "name": "LpcACPIEC.bin (PawnIO.Modules)",
        "version": "embedded",
        "description": "Microsoft-signed PawnIO ACPI EC kernel module from namazso/PawnIO.Modules.",
        "externalReferences": [
            {"type": "vcs", "url": "https://github.com/namazso/PawnIO.Modules"},
            {"type": "website", "url": "https://pawnio.eu/"},
        ],
    }
    if pawnio_hash:
        pawnio_comp["hashes"] = [{"alg": "SHA-256", "content": pawnio_hash}]
    components.append(pawnio_comp)

    iomon_font = repo_root / "Resources" / "IoMon.ttf"
    iomon_hash = sha256_file(iomon_font)
    iomon_comp: dict[str, Any] = {
        "type": "data",
        "bom-ref": "asset:Resources/IoMon.ttf",
        "name": "IoMon.ttf",
        "version": "embedded",
        "description": "Embedded monospaced numeric font used for system tray badges and telemetry readouts.",
    }
    if iomon_hash:
        iomon_comp["hashes"] = [{"alg": "SHA-256", "content": iomon_hash}]
    components.append(iomon_comp)

    components.append(
        {
            "type": "library",
            "bom-ref": "asset:lucide-icons",
            "name": "Lucide Icons (SVG Path Geometry)",
            "version": "embedded",
            "licenses": [{"expression": "ISC"}],
            "description": "Stroke vector icon path data embedded in Slint UI navigation.",
            "externalReferences": [{"type": "website", "url": "https://lucide.dev/"}],
        }
    )

    # Dependency graph
    dependencies: list[dict[str, Any]] = [
        {
            "ref": root_bom_ref,
            "dependsOn": sorted(
                [bom_ref_by_pkg_id[pid] for pid in workspace_members if pid in bom_ref_by_pkg_id]
                + [
                    "asset:Resources/LpcACPIEC.bin",
                    "asset:Resources/IoMon.ttf",
                    "asset:lucide-icons",
                ]
            ),
        }
    ]

    for node in sorted(nodes, key=lambda n: bom_ref_by_pkg_id.get(n["id"], n["id"])):
        nid = node["id"]
        if nid not in bom_ref_by_pkg_id:
            continue
        dep_refs = sorted(
            {
                bom_ref_by_pkg_id[dep_id]
                for dep_id in node.get("dependencies", [])
                if dep_id in bom_ref_by_pkg_id
            }
        )
        dependencies.append({"ref": bom_ref_by_pkg_id[nid], "dependsOn": dep_refs})

    sbom: dict[str, Any] = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": deterministic_urn(f"omenmon-reborn-{detected_version}-x86_64-pc-windows-msvc"),
        "version": 1,
        "metadata": {
            "tools": {
                "components": [
                    {
                        "type": "application",
                        "name": "omenmon-generate-sbom",
                        "version": "1.0.0",
                    }
                ]
            },
            "component": {
                "type": "application",
                "bom-ref": root_bom_ref,
                "name": "OmenMon Reborn",
                "version": detected_version,
                "description": "Native Rust Windows x64 hardware monitoring & control utility for HP Omen & Victus laptops.",
                "licenses": [{"expression": "GPL-3.0-only"}],
                "externalReferences": [
                    {"type": "vcs", "url": "https://github.com/seakyy/OmenMon-Reborn"},
                    {"type": "distribution", "url": "https://github.com/seakyy/OmenMon-Reborn/releases"},
                ],
            },
        },
        "components": components,
        "dependencies": dependencies,
    }
    return sbom


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate CycloneDX 1.5 JSON SBOM for OmenMon Reborn")
    parser.add_argument("--repo-root", default=".", help="Workspace root directory (default: current directory)")
    parser.add_argument("--version", default=None, help="Release version string (e.g. 2.0.0 or 2.0.0-rc1)")
    parser.add_argument("--output", required=True, help="Destination JSON file path")
    args = parser.parse_args()

    repo_root = pathlib.Path(args.repo_root).resolve()
    out_path = pathlib.Path(args.output).resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)

    sbom = build_sbom(repo_root, args.version)
    serialized = json.dumps(sbom, indent=2, ensure_ascii=False) + "\n"
    out_path.write_text(serialized, encoding="utf-8", newline="\n")

    print(
        f"[OK] Generated CycloneDX 1.5 SBOM: {out_path} "
        f"({len(sbom['components'])} components, {len(sbom['dependencies'])} dependency nodes)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
