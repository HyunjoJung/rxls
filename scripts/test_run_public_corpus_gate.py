#!/usr/bin/env python3
"""Tests for the public-corpus gate shared by CI and the release."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import subprocess
import sys
import tempfile
import threading
import unittest
from email.message import Message
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import run_public_corpus_gate as gate  # noqa: E402


REJECTED = "invalid_cfb:excluded_malformed_container:ole2_signature_corrupt_container"
EXPECTED_FAILURE = (
    "failure: .xls test-data/ok.xls kind=invalid_cfb decision=excluded_malformed_container "
    "evidence=ole2_signature_corrupt_container container=ole2 extension_mismatch=false "
    f"parse: invalid CFB expected=reject:{REJECTED}"
)
CHANGED_FAILURE = (
    "failure: .xls test-data/cut off.xls kind=cfb_io decision=needs_parser_triage "
    "evidence=parser_or_support_classification container=ole2 extension_mismatch=false "
    f"parse: failed to fill whole buffer expected=reject:{REJECTED}"
)
ACCEPTED = (
    "unexpected_accept: .xls test-data/opened.xls expected_kind=invalid_cfb "
    "expected_decision=excluded_malformed_container "
    "expected_evidence=ole2_signature_corrupt_container"
)


def _stage(name: str) -> gate.Stage:
    return next(stage for stage in gate.stages() if stage.name == name)


class FailureSummaryTests(unittest.TestCase):
    def test_corpus_summary_lists_only_mismatches(self) -> None:
        summary = gate.failure_summary(
            _stage("corpus report"),
            1,
            [EXPECTED_FAILURE, CHANGED_FAILURE, ACCEPTED, "truncated: false"],
            {"test-data/cut off.xls": ["local/public-corpus/poi/test-data/cut off.xls"]},
        )

        self.assertIn("2 file(s) differ", summary)
        self.assertNotIn("ok.xls", summary)
        self.assertIn(
            "  local/public-corpus/poi/test-data/cut off.xls\n"
            f"    expected: reject:{REJECTED}\n"
            "    actual:   reject:cfb_io:needs_parser_triage:parser_or_support_classification\n"
            "    error:    parse: failed to fill whole buffer\n",
            summary,
        )
        self.assertIn(
            f"  test-data/opened.xls\n    expected: reject:{REJECTED}\n    actual:   open\n",
            summary,
        )
        self.assertTrue(summary.endswith(gate.RERUN))

    def test_failure_of_a_file_expected_to_open_is_listed(self) -> None:
        line = EXPECTED_FAILURE.replace(f"reject:{REJECTED}", "open")

        self.assertIn("expected: open", gate.corpus_mismatches([line], {})[0])

    def test_files_without_a_recorded_expectation_follow_the_report_rule(self) -> None:
        lines = [
            line.replace(f"reject:{REJECTED}", "classification")
            for line in (EXPECTED_FAILURE, CHANGED_FAILURE)
        ]

        details = gate.corpus_mismatches(lines, {})
        self.assertEqual(len(details), 1)
        self.assertIn("cut off.xls", details[0])

    def test_parity_summary_reads_every_report_format(self) -> None:
        lines = [
            "  a.ods: 0.250 (12 values)",
            "  b.xlsb: 0.500 (3 values, oracle=pyxlsb)",
            "  fine.xlsb: 1.000 (3 values, oracle=pyxlsb)",
            "low-parity: 0.750 c.xlsx",
            "low-parity: ratio=0.900 gold_chars=5 rxls_chars=4 path=d e.xls",
            "low-parity: ratio=0.995 gold_chars=5 rxls_chars=5 path=fine.xls",
            "rxls vs xlrd: mean parity 60.000%   >=99%: 1/5",
        ]

        self.assertEqual(
            gate.low_scores(lines),
            ["  0.250 a.ods", "  0.500 b.xlsb", "  0.750 c.xlsx", "  0.900 d e.xls"],
        )
        summary = gate.failure_summary(_stage("xls parity"), 1, lines, {})
        self.assertIn("actual: rxls vs xlrd: mean parity 60.000%", summary)
        self.assertIn("expected: mean of at least 99%", summary)
        self.assertNotIn("fine", summary)

    def test_other_failures_repeat_the_last_output_and_long_lists_are_cut(self) -> None:
        error = "public baseline: xls comparable: expected 1, found 2"
        self.assertIn(error, gate.failure_summary(_stage("baseline"), 1, [error], {}))

        summary = gate.failure_summary(_stage("corpus report"), 1, [CHANGED_FAILURE] * 60, {})
        self.assertIn("60 file(s) differ", summary)
        self.assertIn("... and 10 more", summary)


class StageTests(unittest.TestCase):
    def _run(self, root: Path, *stages: gate.Stage) -> tuple[int, str]:
        output = io.StringIO()
        with mock.patch.object(gate, "stages", return_value=stages):
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                status = gate.run_gate(root)
        return status, output.getvalue()

    def test_reports_are_written_and_the_first_failure_stops_the_gate(self) -> None:
        code = "print('files: 1'); print('detail'); raise SystemExit({})"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            passing = gate.Stage(
                "pass", (sys.executable, "-c", code.format(0)), "target/a.txt", "target/s.txt"
            )
            failing = gate.Stage("fail", (sys.executable, "-c", code.format(3)), "target/b.txt")
            never = gate.Stage("never", (sys.executable, "-c", ""), "target/c.txt")

            status, output = self._run(root, passing, failing, never)

            self.assertEqual(status, 1)
            self.assertEqual((root / "target/a.txt").read_bytes(), b"files: 1\ndetail\n")
            self.assertEqual((root / "target/s.txt").read_bytes(), b"files: 1\n")
            self.assertTrue((root / "target/b.txt").is_file())
            self.assertFalse((root / "target/c.txt").exists())
            self.assertIn("PUBLIC CORPUS GATE FAILED: fail (exit 3)", output)
            self.assertEqual(self._run(root, passing)[0], 0)

    def test_missing_summary_lines_and_missing_programs_fail(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            silent = gate.Stage(
                "silent", (sys.executable, "-c", "print('x')"), "target/a.txt", "target/s.txt"
            )
            missing = gate.Stage("missing", ("rxls-program-that-does-not-exist",))

            self.assertEqual(self._run(root, silent)[0], 1)
            status, output = self._run(root, missing)
            self.assertEqual(status, 1)
            self.assertIn("cannot run rxls-program-that-does-not-exist", output)


def _load_fetch():
    spec = importlib.util.spec_from_file_location(
        "fetch_public_corpus", ROOT / "scripts" / "fetch-public-corpus.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _http_error(code: int) -> HTTPError:
    return HTTPError("https://example.invalid/", code, "error", Message(), None)


class FetchTests(unittest.TestCase):
    def test_transient_errors_are_retried_and_permanent_ones_are_not(self) -> None:
        fetch = _load_fetch()
        payload = b"workbook"
        file = {
            "source": "poi", "path": "a.xls", "url": "https://example.invalid/a.xls",
            "size": len(payload), "git_blob_sha": None,
        }
        good = mock.MagicMock()
        good.__enter__.return_value.read.return_value = payload
        cases = (
            ([_http_error(503), TimeoutError("slow"), good], "downloaded", 3),
            ([_http_error(404), good], "failed", 1),
            ([_http_error(503)] * 6, "failed", 6),
        )
        for responses, status, calls in cases:
            with self.subTest(status=status, calls=calls):
                outage = mock.Mock()
                outage.wait.return_value = False
                with tempfile.TemporaryDirectory() as directory:
                    with mock.patch.object(fetch, "urlopen", side_effect=responses) as urlopen:
                        result = fetch.download_one(file, Path(directory), False, outage)
                self.assertEqual(result["status"], status)
                self.assertEqual(urlopen.call_count, calls)
                self.assertEqual(outage.set.called, calls == 6)

        # Another file already ran out of attempts, so this one does not wait.
        outage = threading.Event()
        outage.set()
        with tempfile.TemporaryDirectory() as directory:
            with mock.patch.object(fetch, "urlopen", side_effect=_http_error(503)) as urlopen:
                fetch.download_one(file, Path(directory), False, outage)
        self.assertEqual(urlopen.call_count, 1)

    def test_corpus_listing_retries_only_transient_errors(self) -> None:
        fetch = _load_fetch()
        url = "https://api.github.com/repos/a/b"
        good = mock.MagicMock()
        good.__enter__.return_value = io.StringIO("{}")
        with mock.patch.object(fetch.time, "sleep"), contextlib.redirect_stderr(io.StringIO()):
            with mock.patch.object(fetch, "urlopen", side_effect=[_http_error(503), good]):
                self.assertEqual(fetch.request_json(url), {})
            with mock.patch.object(fetch, "urlopen", side_effect=_http_error(403)) as urlopen:
                with self.assertRaises(HTTPError):
                    fetch.request_json(url)
        self.assertEqual(urlopen.call_count, 1)

    def test_token_is_sent_only_to_the_github_api_and_not_after_redirects(self) -> None:
        fetch = _load_fetch()

        def sent(url: str, environment: dict[str, str]):
            with mock.patch.dict(fetch.os.environ, environment, clear=True):
                with mock.patch.object(fetch, "urlopen") as urlopen:
                    urlopen.return_value.__enter__.return_value = io.StringIO("{}")
                    fetch.request_json(url)
            return urlopen.call_args.args[0]

        token = {"GITHUB_TOKEN": "example"}
        request = sent("https://api.github.com/repos/a/b", token)
        self.assertEqual(request.unredirected_hdrs, {"Authorization": "Bearer example"})
        self.assertNotIn("Authorization", request.headers)
        self.assertFalse(sent("https://example.invalid/", token).has_header("Authorization"))
        self.assertFalse(
            sent("https://api.github.com/repos/a/b", {}).has_header("Authorization")
        )


class ScopeTests(unittest.TestCase):
    def test_affecting_paths_exist_and_include_every_stage_script(self) -> None:
        for path in gate.AFFECTING_PATHS:
            with self.subTest(path=path):
                # Packaged sources omit the workflows.
                if not path.startswith(".github/") or (ROOT / ".github").is_dir():
                    self.assertTrue((ROOT / path).exists())
        for stage in gate.stages():
            for argument in stage.command:
                if argument.startswith(("scripts/", "tests/")):
                    self.assertIn(argument, gate.AFFECTING_PATHS)

    def test_only_affecting_changes_select_the_gate(self) -> None:
        self.assertTrue(gate.is_affected(["docs/x.md", "src/xls/mod.rs"]))
        self.assertTrue(gate.is_affected(["Cargo.lock"]))
        self.assertFalse(gate.is_affected([]))
        self.assertFalse(
            gate.is_affected(["README.md", "viewer/src/a.ts", "render/Cargo.lock", "src.md"])
        )

    def test_git_comparison_covers_renames_and_unknown_revisions(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def git(*arguments: str) -> str:
                return subprocess.run(
                    ("git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                     "-c", "commit.gpgsign=false", *arguments),
                    cwd=root, check=True, stdout=subprocess.PIPE, encoding="utf-8",
                ).stdout.strip()

            git("init", "-q")
            (root / "src").mkdir()
            (root / "src" / "a.rs").write_text("same content\n", encoding="utf-8")
            git("add", ".")
            git("commit", "-qm", "one")
            base = git("rev-parse", "HEAD")
            git("mv", "src/a.rs", "moved.rs")
            git("commit", "-qm", "two")

            self.assertEqual(gate.changed_paths(base, root), ["moved.rs", "src/a.rs"])
            self.assertEqual(gate.changed_paths(git("rev-parse", "HEAD"), root), [])
            self.assertIsNone(gate.changed_paths("0" * 40, root))
            for revision in ("", "HEAD", "--output=x"):
                self.assertIsNone(gate.changed_paths(revision, root))

    def test_unknown_changes_run_the_gate(self) -> None:
        for changed, expected in ((None, "true"), ([], "false"), (["src/lib.rs"], "true")):
            output = io.StringIO()
            with mock.patch.object(gate, "changed_paths", return_value=changed):
                with contextlib.redirect_stdout(output):
                    self.assertEqual(gate.main(["--changed-since", ""]), 0)
            self.assertEqual(output.getvalue(), f"run={expected}\n")


if __name__ == "__main__":
    unittest.main()
