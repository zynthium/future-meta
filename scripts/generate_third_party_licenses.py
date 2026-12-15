#!/usr/bin/env python3
"""Generate or verify THIRD_PARTY_LICENSES.txt for future-meta-py wheel builds."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
OUTPUT_PATH = ROOT / "THIRD_PARTY_LICENSES.txt"
EXPLICIT_NOTICE_CRATES = (
    "ring",
    "rustls-webpki",
    "subtle",
    "unicode-ident",
    "untrusted",
    "webpki-roots",
    "zlib-rs",
    "zstd-sys",
)
LICENSE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")
TABLE_ROW_RE = re.compile(r"^\| ([^|]+) \| ([^|]+) \| ([^|]+) \| ([^|]+) \|$")


def third_party_crates():
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked"],
            cwd=ROOT,
            text=True,
        )
    )
    pkgs = {pkg["id"]: pkg for pkg in meta["packages"]}
    resolve = {node["id"]: node["deps"] for node in meta["resolve"]["nodes"]}
    py_id = next(
        pkg["id"] for pkg in meta["packages"] if pkg["name"] == "future-meta-py"
    )
    visited = set()
    stack = [py_id]
    while stack:
        current = stack.pop()
        if current in visited:
            continue
        visited.add(current)
        for dep in resolve[current]:
            kinds = {dk.get("kind") for dk in dep.get("dep_kinds", [])}
            if kinds != {"dev"}:
                stack.append(dep["pkg"])
    crates = [
        pkgs[pkg_id] for pkg_id in visited if pkgs[pkg_id].get("source") is not None
    ]
    return sorted(crates, key=lambda pkg: (pkg["name"], pkg["version"]))


def expected_rows(crates):
    return [
        (
            pkg["name"],
            pkg["version"],
            (pkg.get("license") or "UNKNOWN").replace("|", "/"),
            (pkg.get("repository") or pkg.get("homepage") or "-").replace("|", "/"),
        )
        for pkg in crates
    ]


def collect_license_files(crate):
    crate_dir = Path(crate["manifest_path"]).parent
    if not crate_dir.is_dir():
        return []
    files = []
    for entry in sorted(crate_dir.iterdir(), key=lambda p: p.name):
        if entry.is_file() and entry.name.upper().startswith(LICENSE_PREFIXES):
            text = entry.read_text(encoding="utf-8", errors="replace").strip()
            if text:
                files.append((entry.name, text))
    return files


def render(crates):
    lines = [
        "# Third-Party Licenses for future-meta (Python Wheel)",
        "",
        "This file lists the third-party Rust crate dependencies statically linked or",
        "compiled into the `future-meta` Python extension (`future-meta-py`), generated",
        "from `Cargo.lock` via `scripts/generate_third_party_licenses.py`.",
        "",
        "## Dependency Attribution Table",
        "",
        "| Crate | Version | License | Repository |",
        "| --- | --- | --- | --- |",
    ]
    for name, version, license_expr, repo in expected_rows(crates):
        lines.append(f"| {name} | {version} | {license_expr} | {repo} |")

    lines.extend(["", "## Explicit Crate License & Notice Texts", ""])
    explicit_set = set(EXPLICIT_NOTICE_CRATES)
    explicit_crates = [c for c in crates if c["name"] in explicit_set]
    for crate in explicit_crates:
        files = collect_license_files(crate)
        if not files:
            raise RuntimeError(
                f"Missing license text in Cargo cache for {crate['name']}@{crate['version']}"
            )
        lines.append(
            f"### {crate['name']} {crate['version']} ({crate.get('license') or 'UNKNOWN'})"
        )
        lines.append("")
        for filename, text in files:
            lines.append(f"--- {filename} ---")
            lines.append(text)
            lines.append("")

    lines.extend(["## Additional Deduplicated License & Notice Texts", ""])
    grouped = defaultdict(list)
    for crate in crates:
        if crate["name"] in explicit_set:
            continue
        for filename, text in collect_license_files(crate):
            normalized = "\n".join(line.rstrip() for line in text.splitlines()).strip()
            grouped[normalized].append((crate["name"], crate["version"], filename, text))

    for normalized in sorted(
        grouped,
        key=lambda key: tuple((item[0], item[1], item[2]) for item in grouped[key]),
    ):
        entries = grouped[normalized]
        labels = ", ".join(f"{name} {ver} ({fname})" for name, ver, fname, _ in entries)
        lines.append(f"### {labels}")
        lines.append("")
        lines.append(entries[0][3])
        lines.append("")

    return "\n".join(lines).rstrip() + "\n"


def check_existing(crates):
    if not OUTPUT_PATH.is_file():
        raise SystemExit(f"Missing {OUTPUT_PATH}; run scripts/generate_third_party_licenses.py --write")
    content = OUTPUT_PATH.read_text(encoding="utf-8")
    actual_rows = []
    for line in content.splitlines():
        if line in ("| Crate | Version | License | Repository |", "| --- | --- | --- | --- |"):
            continue
        match = TABLE_ROW_RE.fullmatch(line)
        if match:
            actual_rows.append(tuple(group.strip() for group in match.groups()))
    want_rows = expected_rows(crates)
    if actual_rows != want_rows:
        raise SystemExit(
            f"THIRD_PARTY_LICENSES.txt is out of date with Cargo.lock "
            f"(expected {len(want_rows)} crates, found {len(actual_rows)}); "
            f"run scripts/generate_third_party_licenses.py --write"
        )
    for name in EXPLICIT_NOTICE_CRATES:
        if f"### {name} " not in content:
            raise SystemExit(
                f"THIRD_PARTY_LICENSES.txt is missing explicit license section for {name}"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="Regenerate THIRD_PARTY_LICENSES.txt")
    mode.add_argument("--check", action="store_true", help="Verify THIRD_PARTY_LICENSES.txt matches Cargo.lock")
    args = parser.parse_args()
    crates = third_party_crates()
    if args.write:
        OUTPUT_PATH.write_text(render(crates), encoding="utf-8")
        print(f"Wrote {OUTPUT_PATH.relative_to(ROOT)} ({len(crates)} third-party crates)")
    else:
        check_existing(crates)
        print(f"Verified {OUTPUT_PATH.relative_to(ROOT)} ({len(crates)} third-party crates)")


if __name__ == "__main__":
    main()
