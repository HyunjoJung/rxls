#!/usr/bin/env python3
"""Verify that a Linux ELF .node addon requires only GLIBC <= 2.28 symbols."""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import subprocess
import sys


GLIBC_RE = re.compile(r"GLIBC_(\d+)\.(\d+)(?:\.(\d+))?")
GLIBC_PRIVATE_RE = re.compile(r"\bGLIBC_PRIVATE\b")


def parse_version(text: str) -> tuple[int, int, int]:
    parts = [int(p) for p in text.split(".")]
    if len(parts) == 2:
        return (parts[0], parts[1], 0)
    if len(parts) == 3:
        return (parts[0], parts[1], parts[2])
    raise ValueError(f"invalid glibc version {text!r}")


def parse_readelf_output(output: str) -> tuple[set[tuple[int, int, int]], bool]:
    versions: set[tuple[int, int, int]] = set()
    for match in GLIBC_RE.finditer(output):
        major = int(match.group(1))
        minor = int(match.group(2))
        patch = int(match.group(3) or 0)
        versions.add((major, minor, patch))
    has_private = GLIBC_PRIVATE_RE.search(output) is not None
    return versions, has_private


def extract_glibc_versions(binary: Path) -> tuple[set[tuple[int, int, int]], bool]:
    completed = subprocess.run(
        ["readelf", "-V", "--wide", str(binary)],
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    return parse_readelf_output(completed.stdout)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="Path to the compiled Linux .node ELF binary")
    parser.add_argument(
        "--max",
        dest="max_version",
        default="2.28",
        help="Maximum allowed GLIBC symbol version (default: 2.28)",
    )
    args = parser.parse_args(argv)
    if not args.binary.is_file():
        print(f"glibc check: binary not found: {args.binary}", file=sys.stderr)
        return 2

    limit = parse_version(args.max_version)
    versions, has_private = extract_glibc_versions(args.binary)
    if has_private:
        print(
            f"glibc check FAILED for {args.binary}: references forbidden GLIBC_PRIVATE symbols",
            file=sys.stderr,
        )
        return 1
    if not versions:
        print(
            f"glibc check: no GLIBC_* version entries found in {args.binary}; failing closed",
            file=sys.stderr,
        )
        return 1

    violations = sorted(v for v in versions if v > limit)
    highest = max(versions)
    highest_str = (
        f"{highest[0]}.{highest[1]}"
        if highest[2] == 0
        else f"{highest[0]}.{highest[1]}.{highest[2]}"
    )
    if violations:
        formatted = ", ".join(
            f"GLIBC_{v[0]}.{v[1]}" + (f".{v[2]}" if v[2] else "") for v in violations
        )
        print(
            f"glibc check FAILED for {args.binary}: requires {formatted} (> GLIBC_{args.max_version})",
            file=sys.stderr,
        )
        return 1

    print(
        f"glibc check passed: {args.binary.name} max required symbol is GLIBC_{highest_str} (<= GLIBC_{args.max_version})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
