#!/usr/bin/env python3
"""Run the pinned 916-file public-corpus gate used by CI and the release.

The stages run in order and stop at the first failure. Each report is printed
and also written under ``target/``. After a failure, the last lines list only
the files or counts that differ from the recorded expectations.

``--changed-since REV`` runs no stage. It prints ``run=true`` or ``run=false``
for ``GITHUB_OUTPUT``, depending on whether the gate can be affected by the
changes between REV and HEAD.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "local/public-corpus/manifest.json"
CORPUS_REPORT = "target/release-corpus-report.txt"
EXTRACT = "target/debug/examples/extract" + (".exe" if sys.platform == "win32" else "")
RERUN = "python3 scripts/run_public_corpus_gate.py"
READERS = 'python3 -m pip install "openpyxl==3.1.5" "pyxlsb==1.0.10" "xlrd==2.0.2"'
MINIMUM = 0.99
MAX_LISTED = 50

# A path ending in "/" matches everything below it. README and validation
# blocks are compared with the baseline by the script tests on every PR.
AFFECTING_PATHS = (
    ".github/workflows/ci.yml",
    "Cargo.lock",
    "Cargo.toml",
    "examples/extract.rs",
    "scripts/fetch-public-corpus.py",
    "scripts/ods-odfpy-parity.py",
    "scripts/oracle_timeout.py",
    "scripts/public_corpus_manifest.py",
    "scripts/run_public_corpus_gate.py",
    "scripts/verify_public_baseline.py",
    "scripts/xls-xlrd-parity.py",
    "scripts/xlsb-pyxlsb-parity.py",
    "scripts/xlsx-openpyxl-parity.py",
    "src/",
    "tests/oracles/public-corpus-baseline.json",
    "tests/oracles/public-corpus-expectations.json",
    "tests/oracles/xlsb-visible-values.json",
)

SUMMARY_LINE = re.compile(r"^(provenance:|manifest:|files:|rxls vs)")
FAILURE_LINE = re.compile(
    r"^failure: \S+ (?P<label>.*?) kind=(?P<kind>\S+) decision=(?P<decision>\S+) "
    r"evidence=(?P<evidence>\S+) container=\S+ extension_mismatch=(?:true|false) "
    r"(?P<error>.*) expected=(?P<expected>.*)$"
)
ACCEPT_LINE = re.compile(
    r"^unexpected_accept: \S+ (?P<label>.*) expected_kind=(?P<kind>\S+) "
    r"expected_decision=(?P<decision>\S+) expected_evidence=(?P<evidence>\S+)$"
)
SCORE_LINES = (
    re.compile(r"^low-parity: ratio=(?P<score>\d\.\d+) .*?path=(?P<path>.*)$"),
    re.compile(r"^low-parity: (?P<score>\d\.\d+) (?P<path>.*)$"),
    re.compile(r"^  (?P<path>.+): (?P<score>\d\.\d+) \(\d+ values.*\)$"),
)


@dataclass(frozen=True)
class Stage:
    name: str
    command: tuple[str, ...]
    output: str | None = None
    summary: str | None = None


def _parity_stage(kind: str, script: str, *extra: str) -> Stage:
    return Stage(
        name=f"{kind} parity",
        command=(
            sys.executable, f"scripts/{script}", "--manifest", MANIFEST,
            "--bin", EXTRACT, "--corpus-report", CORPUS_REPORT,
            "--min", str(MINIMUM), *extra, "--show-skips", "200",
        ),
        output=f"target/release-{kind}-parity-full.txt",
        summary=f"target/release-{kind}-parity-summary.txt",
    )


def stages() -> tuple[Stage, ...]:
    return (
        Stage("fetch", (sys.executable, "scripts/fetch-public-corpus.py")),
        Stage(
            "build",
            ("cargo", "build", "--all-features", "--example", "extract", "--locked"),
        ),
        Stage(
            "corpus report",
            (
                "cargo", "run", "--bin", "rxls", "--all-features", "--locked", "--",
                # Above the manifest size, so no mismatch is cut from the report.
                "corpus-report", MANIFEST, "--limit", "1000",
            ),
            output=CORPUS_REPORT,
        ),
        _parity_stage("xls", "xls-xlrd-parity.py", "--show-worst", "20"),
        _parity_stage("ooxml", "xlsx-openpyxl-parity.py", "--show-worst", "20"),
        _parity_stage(
            "xlsb", "xlsb-pyxlsb-parity.py",
            "--expected-values", "tests/oracles/xlsb-visible-values.json",
        ),
        _parity_stage("ods", "ods-odfpy-parity.py"),
        Stage(
            "baseline",
            (
                sys.executable, "scripts/verify_public_baseline.py",
                "--corpus-report", CORPUS_REPORT,
                "--xls", "target/release-xls-parity-full.txt",
                "--ooxml", "target/release-ooxml-parity-full.txt",
                "--xlsb", "target/release-xlsb-parity-full.txt",
                "--ods", "target/release-ods-parity-full.txt",
                "--readme", "README.md",
                "--readme-ko", "README.ko.md",
                "--validation-doc", "docs/validation.md",
            ),
        ),
    )


def run_stage(stage: Stage, root: Path) -> tuple[int, list[str]]:
    """Run one stage, copying its report to the console and its output file."""

    print(f"== {stage.name}", flush=True)
    lines: list[str] = []
    # Reports keep stderr out of the file. Other stages have no file, so their
    # errors can be captured for the closing summary.
    process = subprocess.Popen(
        stage.command,
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=None if stage.output else subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
        env={**os.environ, "PYTHONUTF8": "1"},
    )
    assert process.stdout is not None
    report = (
        (root / stage.output).open("w", encoding="utf-8", newline="\n")
        if stage.output
        else None
    )
    try:
        for line in process.stdout:
            print(line, end="", flush=True)
            lines.append(line.rstrip("\n"))
            if report:
                report.write(line)
    finally:
        if report:
            report.close()
        process.stdout.close()
        status = process.wait()
    if status == 0 and stage.summary:
        kept = [line for line in lines if SUMMARY_LINE.match(line)]
        if not kept:
            print(f"{stage.name}: the report has no summary lines", file=sys.stderr)
            return 1, lines
        (root / stage.summary).write_text(
            "".join(f"{line}\n" for line in kept), encoding="utf-8", newline="\n"
        )
    return status, lines


def _local_paths(root: Path) -> dict[str, list[str]]:
    """Map each corpus label to its downloaded files; labels omit the source."""

    try:
        files = json.loads((root / MANIFEST).read_text(encoding="utf-8"))["files"]
        paths: dict[str, list[str]] = {}
        for item in files:
            paths.setdefault(item["path"], []).append(item["local_path"])
        return paths
    except (OSError, ValueError, KeyError, TypeError):
        return {}


def corpus_mismatches(lines: list[str], paths: dict[str, list[str]]) -> list[str]:
    """Describe only the files whose result differs from the expectation."""

    details: list[str] = []
    for line in lines:
        if match := FAILURE_LINE.match(line):
            actual = f"reject:{match['kind']}:{match['decision']}:{match['evidence']}"
            expected = match["expected"]
            if expected == actual:
                continue
            # Without a recorded expectation, only untriaged failures count.
            if expected == "classification" and match["decision"] != "needs_parser_triage":
                continue
            result = f"{actual}\n    error:    {match['error']}"
        elif match := ACCEPT_LINE.match(line):
            expected = f"reject:{match['kind']}:{match['decision']}:{match['evidence']}"
            result = "open"
        else:
            continue
        name = " or ".join(paths.get(match["label"], [match["label"]]))
        details.append(f"  {name}\n    expected: {expected}\n    actual:   {result}")
    return details


def low_scores(lines: list[str]) -> list[str]:
    """List the files below the minimum, lowest first."""

    scores: list[tuple[float, str]] = []
    for line in lines:
        for pattern in SCORE_LINES:
            if match := pattern.match(line):
                if float(match["score"]) < MINIMUM:
                    scores.append((float(match["score"]), match["path"]))
                break
    return [f"  {score:.3f} {path}" for score, path in sorted(scores)]


def failure_summary(
    stage: Stage, status: int, lines: list[str], paths: dict[str, list[str]]
) -> str:
    """Build the closing section for a failed stage."""

    result = [f"PUBLIC CORPUS GATE FAILED: {stage.name} (exit {status})"]
    details: list[str] = []
    if stage.output == CORPUS_REPORT:
        details = corpus_mismatches(lines, paths)
        if details:
            result.append(f"{len(details)} file(s) differ from the recorded expectation:")
    elif stage.output:
        means = [line for line in lines if line.startswith("rxls vs")]
        result.extend(f"actual: {line}" for line in means)
        result.append(f"expected: mean of at least {MINIMUM:.0%}")
        details = low_scores(lines)
        if details:
            result.append("Lowest files:")
    if not details:
        # Baseline errors already state the expected and the found value.
        details = [f"  {line}" for line in lines[-10:] if line.strip()]
        if details:
            result.append("Last output:")
    result.extend(details[:MAX_LISTED])
    if len(details) > MAX_LISTED:
        result.append(f"  ... and {len(details) - MAX_LISTED} more")
    if stage.output:
        result.append(f"Full report: {stage.output}")
    result.extend(
        (
            "Expectations: tests/oracles/public-corpus-expectations.json and "
            "tests/oracles/public-corpus-baseline.json",
            "Run it locally:",
            f"  {READERS}",
            f"  {RERUN}",
        )
    )
    return "\n".join(result)


def run_gate(root: Path = ROOT) -> int:
    (root / "target").mkdir(exist_ok=True)
    for stage in stages():
        try:
            status, lines = run_stage(stage, root)
        except OSError as error:
            status, lines = 1, [f"cannot run {stage.command[0]}: {error}"]
        if status:
            sys.stderr.flush()
            summary = failure_summary(stage, status, lines, _local_paths(root))
            print(f"\n{summary}", flush=True)
            return 1
    print("public corpus gate: passed")
    return 0


def is_affected(changed: list[str]) -> bool:
    return any(
        path.startswith(prefix) if prefix.endswith("/") else path == prefix
        for path in changed
        for prefix in AFFECTING_PATHS
    )


def changed_paths(revision: str, root: Path = ROOT) -> list[str] | None:
    """List the paths changed since a commit, or None when Git cannot tell."""

    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        return None
    try:
        result = subprocess.run(
            ("git", "diff", "--name-only", "--no-renames", "-z", revision, "HEAD"),
            cwd=root,
            stdout=subprocess.PIPE,
            encoding="utf-8",
            timeout=120,
        )
    except (OSError, UnicodeDecodeError, subprocess.TimeoutExpired) as error:
        print(f"public corpus gate: {error}", file=sys.stderr)
        return None
    if result.returncode:
        return None
    return [path for path in result.stdout.split("\0") if path]


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--changed-since",
        metavar="REV",
        help="only report whether the gate applies; an empty or unknown REV means it does",
    )
    args = parser.parse_args(argv)
    if args.changed_since is None:
        return run_gate()
    changed = changed_paths(args.changed_since)
    affected = changed is None or is_affected(changed)
    print(f"run={'true' if affected else 'false'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
