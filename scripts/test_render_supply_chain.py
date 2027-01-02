#!/usr/bin/env python3
"""Tests for locked render-worker legal and CycloneDX evidence."""

from __future__ import annotations

import gzip
import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import tomllib
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "render_supply_chain.py"


def _load():
    spec = importlib.util.spec_from_file_location("render_supply_chain", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class RenderSupplyChainTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.supply = _load()

    def test_cargo_metadata_decodes_subprocess_output_as_utf8(self) -> None:
        completed = mock.Mock(stdout="{}")
        with mock.patch.object(
            self.supply.subprocess, "run", return_value=completed
        ) as run:
            self.assertEqual(self.supply.cargo_metadata(Path("Cargo.toml")), {})

        self.assertEqual(run.call_args.kwargs["encoding"], "utf-8")
        self.assertTrue(run.call_args.kwargs["text"])

    def test_cargo_failures_show_the_cause_and_lockfile_fix(self) -> None:
        manifest = Path("bindings/wasm/Cargo.toml")
        stale = (
            "    Updating crates.io index\n"
            "error: cannot update the lock file bindings/wasm/Cargo.lock because "
            "--locked was passed to prevent this\n"
        )
        fix = "cargo update --workspace --manifest-path bindings/wasm/Cargo.toml"
        for stderr, cause, has_fix in (
            (stale, "cannot update the lock file", True),
            ("error: failed to parse manifest\n", "failed to parse manifest", False),
            ("", "(no output)", False),
        ):
            failure = self.supply.subprocess.CalledProcessError(
                101, ["cargo"], stderr=stderr
            )
            with (
                self.subTest(cause=cause),
                mock.patch.object(self.supply.subprocess, "run", side_effect=failure),
                self.assertRaises(self.supply.SupplyChainError) as caught,
            ):
                self.supply.cargo_metadata(manifest)
            message = str(caught.exception)
            self.assertIn(cause, message)
            self.assertNotIn("Updating crates.io", message)
            self.assertEqual(fix in message, has_fix)

    def test_mcp_profile_covers_supported_native_targets(self) -> None:
        profile = self.supply.PROFILE_CONFIGS["mcp"]
        self.assertEqual(profile["crate_name"], "rxls-mcp")
        self.assertEqual(profile["manifest"], Path("bindings/mcp/Cargo.toml"))
        self.assertEqual(
            profile["target"],
            (
                "x86_64-unknown-linux-gnu",
                "aarch64-unknown-linux-gnu",
                "x86_64-apple-darwin",
                "aarch64-apple-darwin",
                "x86_64-pc-windows-msvc",
                "aarch64-pc-windows-msvc",
            ),
        )

    def test_python_profile_covers_supported_native_targets(self) -> None:
        profile = self.supply.PROFILE_CONFIGS["python"]
        self.assertEqual(profile["crate_name"], "rxls-py")
        self.assertEqual(profile["manifest"], Path("bindings/python/Cargo.toml"))
        self.assertEqual(
            profile["target"],
            (
                "x86_64-unknown-linux-gnu",
                "aarch64-unknown-linux-gnu",
                "x86_64-apple-darwin",
                "aarch64-apple-darwin",
                "x86_64-pc-windows-msvc",
                "aarch64-pc-windows-msvc",
            ),
        )

    def test_node_profile_covers_supported_native_targets(self) -> None:
        profile = self.supply.PROFILE_CONFIGS["node"]
        self.assertEqual(profile["crate_name"], "rxls-node")
        self.assertEqual(profile["manifest"], Path("bindings/node/Cargo.toml"))
        self.assertEqual(
            profile["target"],
            (
                "x86_64-unknown-linux-gnu",
                "aarch64-unknown-linux-gnu",
                "x86_64-apple-darwin",
                "aarch64-apple-darwin",
                "x86_64-pc-windows-msvc",
            ),
        )

    def test_mcp_legal_overrides_are_exactly_pinned(self) -> None:
        expected = {
            "name": "UPSTREAM-LICENSE-rust-sdk-79437f29",
            "url": (
                "https://raw.githubusercontent.com/modelcontextprotocol/rust-sdk/"
                "79437f291b2c44053d00dcd5db969fd0cca7c887/LICENSE"
            ),
            "sha256": "0382b0057770ca05e9c350a50aa3b1c1fea84da0bc81d723bf00b9aa841be58a",
        }
        self.assertEqual(self.supply.LEGAL_URL_OVERRIDES[("rmcp", "3.5.1")], expected)
        self.assertEqual(
            self.supply.LEGAL_URL_OVERRIDES[("rmcp-macros", "3.5.1")], expected
        )

    def test_node_legal_overrides_are_exactly_pinned(self) -> None:
        sha256 = "3f1ce66533302df3a32edbfdfc0b78f0dd34659e4c1f5817162e5ea3c2297215"
        for identity, commit in (
            (("napi", "3.18.0"), "9536901304ccc7bbaa9f5efb6dd68072edf8aeb0"),
            (("napi-derive", "3.9.0"), "9536901304ccc7bbaa9f5efb6dd68072edf8aeb0"),
            (("napi-derive-backend", "9.0.0"), "3aec61ffbbb72d9da45dbd2a7b84dfb8aef3836b"),
            (("napi-sys", "3.4.1"), "d9cb526c15e63ba30e06b4d169068c9854180595"),
        ):
            self.assertEqual(
                self.supply.LEGAL_URL_OVERRIDES[identity],
                {
                    "name": f"UPSTREAM-LICENSE-napi-rs-{commit[:8]}",
                    "url": f"https://raw.githubusercontent.com/napi-rs/napi-rs/{commit}/LICENSE",
                    "sha256": sha256,
                },
            )

    def test_native_metadata_merge_unions_target_filtered_edges(self) -> None:
        linux = {
            "packages": [{"id": "root"}, {"id": "dep"}],
            "workspace_members": ["root"],
            "resolve": {
                "nodes": [
                    {
                        "id": "root",
                        "deps": [
                            {
                                "name": "dep",
                                "pkg": "dep",
                                "dep_kinds": [{"kind": None, "target": "cfg(unix)"}],
                            }
                        ],
                    }
                ]
            },
        }
        windows = {
            "packages": [{"id": "root"}, {"id": "dep"}, {"id": "win"}],
            "workspace_members": ["root"],
            "resolve": {
                "nodes": [
                    {
                        "id": "root",
                        "deps": [
                            {
                                "name": "dep",
                                "pkg": "dep",
                                "dep_kinds": [{"kind": None, "target": "cfg(windows)"}],
                            },
                            {
                                "name": "win",
                                "pkg": "win",
                                "dep_kinds": [{"kind": None, "target": "cfg(windows)"}],
                            },
                        ],
                    }
                ]
            },
        }

        merged = self.supply._merge_metadata([linux, windows])
        self.assertEqual(
            [package["id"] for package in merged["packages"]],
            ["dep", "root", "win"],
        )
        root = next(node for node in merged["resolve"]["nodes"] if node["id"] == "root")
        self.assertEqual([dependency["pkg"] for dependency in root["deps"]], ["dep", "win"])
        dep = next(dependency for dependency in root["deps"] if dependency["pkg"] == "dep")
        self.assertEqual(
            {kind["target"] for kind in dep["dep_kinds"]},
            {"cfg(unix)", "cfg(windows)"},
        )

    def _write_crate(
        self,
        path: Path,
        name: str,
        version: str,
        files: dict[str, bytes],
    ) -> str:
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("wb") as destination:
            with gzip.GzipFile(
                filename="", fileobj=destination, mode="wb", mtime=0
            ) as compressed:
                with tarfile.open(fileobj=compressed, mode="w") as archive:
                    for relative, payload in sorted(files.items()):
                        member = tarfile.TarInfo(f"{name}-{version}/{relative}")
                        member.mode = 0o644
                        member.mtime = 0
                        member.size = len(payload)
                        archive.addfile(member, io.BytesIO(payload))
        return self.supply.sha256_bytes(path.read_bytes())

    def _archive_path(self, package: dict) -> Path:
        package_root = Path(package["manifest_path"]).parent
        registry_id = package_root.parent.name
        registry_root = package_root.parent.parent.parent
        return (
            registry_root
            / "cache"
            / registry_id
            / f"{package['name']}-{package['version']}.crate"
        )

    def _fixture(
        self,
        root: Path,
        *,
        legal_payload: bytes = b"Shared fixture license\n",
    ) -> tuple[dict, dict]:
        source = "registry+https://github.com/rust-lang/crates.io-index"
        registry_id = "index.crates.io-rxls-test"
        package_specs = (
            ("root", "rxls-render-wasm", "0.1.2", None, "MIT"),
            ("local", "rxls-render", "0.1.0", None, "MIT"),
            ("dep-a", "dep-a", "1.0.0", source, "MIT"),
            ("dep-b", "dep-b", "2.0.0", source, "Apache-2.0"),
            ("build", "build-only", "3.0.0", source, "MIT"),
            ("dev", "dev-only", "4.0.0", source, "MIT"),
        )
        packages = []
        lock_packages = []
        for package_id, name, version, package_source, license_expression in package_specs:
            if package_source is None:
                package_root = root / package_id
            else:
                package_root = (
                    root / "registry" / "src" / registry_id / f"{name}-{version}"
                )
            package_root.mkdir(parents=True)
            (package_root / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
            if package_source is not None:
                (package_root / "LICENSE").write_text(
                    legal_payload.decode("utf-8"), encoding="utf-8", newline=""
                )
            packages.append(
                {
                    "id": package_id,
                    "name": name,
                    "version": version,
                    "license": license_expression,
                    "license_file": None,
                    "manifest_path": str(package_root / "Cargo.toml"),
                    "source": package_source,
                }
            )
            lock_entry = {"name": name, "version": version}
            if package_source is not None:
                archive = (
                    root
                    / "registry"
                    / "cache"
                    / registry_id
                    / f"{name}-{version}.crate"
                )
                checksum = self._write_crate(
                    archive,
                    name,
                    version,
                    {"Cargo.toml": b"[package]\n", "LICENSE": legal_payload},
                )
                lock_entry.update(
                    {
                        "source": package_source,
                        "checksum": checksum,
                    }
                )
            lock_packages.append(lock_entry)

        normal = [{"kind": None, "target": None}]
        metadata = {
            "workspace_members": ["root"],
            "packages": packages,
            "resolve": {
                "nodes": [
                    {
                        "id": "root",
                        "deps": [
                            {"pkg": "local", "dep_kinds": normal},
                            {"pkg": "dep-b", "dep_kinds": normal},
                            {
                                "pkg": "build",
                                "dep_kinds": [{"kind": "build", "target": None}],
                            },
                            {
                                "pkg": "dev",
                                "dep_kinds": [{"kind": "dev", "target": None}],
                            },
                        ],
                    },
                    {
                        "id": "local",
                        "deps": [{"pkg": "dep-a", "dep_kinds": normal}],
                    },
                    {"id": "dep-a", "deps": []},
                    {"id": "dep-b", "deps": []},
                    {"id": "build", "deps": []},
                    {"id": "dev", "deps": []},
                ]
            },
        }
        return metadata, {"version": 4, "package": lock_packages}

    def test_notice_covers_only_normal_target_closure_and_deduplicates_legal_texts(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            notice, summary = self.supply.render_notice(metadata, lock, "a" * 64)
            repeated, _ = self.supply.render_notice(metadata, lock, "a" * 64)

        self.assertEqual(notice, repeated)
        self.assertEqual(summary, {"packages": 2, "legal_texts": 1})
        self.assertIn("PACKAGE: dep-a 1.0.0", notice)
        self.assertIn("PACKAGE: dep-b 2.0.0", notice)
        self.assertNotIn("build-only", notice)
        self.assertNotIn("dev-only", notice)
        self.assertNotIn(temporary, notice)
        self.assertEqual(notice.count("LEGAL TEXT SHA-256:"), 1)

    def test_notice_normalizes_display_line_endings_but_keeps_raw_identity(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            payload = b"first\r\nsecond\rthird\n"
            metadata, lock = self._fixture(
                Path(temporary), legal_payload=payload
            )

            notice, summary = self.supply.render_notice(
                metadata,
                lock,
                "a" * 64,
            )
            repeated, _ = self.supply.render_notice(
                metadata,
                lock,
                "a" * 64,
            )

        self.assertEqual(notice, repeated)
        self.assertEqual(summary, {"packages": 2, "legal_texts": 1})
        self.assertIn(
            f"LEGAL TEXT SHA-256: {self.supply.sha256_bytes(payload)}",
            notice,
        )
        self.assertIn("first\nsecond\nthird\n----- END LEGAL TEXT -----", notice)
        self.assertNotIn("\r", notice)

    def test_notice_ignores_tampered_extracted_legal_files(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            for package in metadata["packages"]:
                if package["source"] is not None:
                    Path(package["manifest_path"]).with_name("LICENSE").write_text(
                        "tampered extracted source\n", encoding="utf-8"
                    )
            notice, _ = self.supply.render_notice(metadata, lock, "a" * 64)

        self.assertIn("Shared fixture license", notice)
        self.assertNotIn("tampered extracted source", notice)

    def test_notice_does_not_require_extracted_legal_files(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            for package in metadata["packages"]:
                if package["source"] is not None:
                    Path(package["manifest_path"]).with_name("LICENSE").unlink()
            notice, summary = self.supply.render_notice(metadata, lock, "a" * 64)

        self.assertIn("Shared fixture license", notice)
        self.assertEqual(summary, {"packages": 2, "legal_texts": 1})

    def test_notice_rejects_archive_without_legal_files(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            package = next(
                item for item in metadata["packages"] if item["id"] == "dep-a"
            )
            checksum = self._write_crate(
                self._archive_path(package),
                package["name"],
                package["version"],
                {"Cargo.toml": b"[package]\n"},
            )
            lock_entry = next(
                item
                for item in lock["package"]
                if item["name"] == package["name"]
                and item["version"] == package["version"]
            )
            lock_entry["checksum"] = checksum
            with self.assertRaisesRegex(
                self.supply.SupplyChainError,
                "dep-a 1.0.0 has no distributable legal file in its registry archive",
            ):
                self.supply.render_notice(metadata, lock, "a" * 64)

    def test_notice_rejects_missing_registry_archive(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            metadata, lock = self._fixture(root)
            package = next(
                item for item in metadata["packages"] if item["id"] == "dep-a"
            )
            self._archive_path(package).unlink()
            with mock.patch.dict(
                self.supply.os.environ, {"CARGO_HOME": str(root)}, clear=False
            ):
                with self.assertRaisesRegex(
                    self.supply.SupplyChainError,
                    "dep-a 1.0.0 registry archive is missing\n(?s:.*)"
                    "cargo fetch --locked --manifest-path other/Cargo.toml$",
                ):
                    self.supply.render_notice(
                        metadata,
                        lock,
                        "a" * 64,
                        manifest_path=Path("other/Cargo.toml"),
                    )

    def test_notice_rejects_registry_archive_checksum_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            package = next(
                item for item in metadata["packages"] if item["id"] == "dep-a"
            )
            with self._archive_path(package).open("ab") as archive:
                archive.write(b"tampered")
            with self.assertRaisesRegex(
                self.supply.SupplyChainError,
                "dep-a 1.0.0 registry archive checksum differs from Cargo.lock",
            ):
                self.supply.render_notice(metadata, lock, "a" * 64)

    def test_core_wasm_profile_uses_its_own_root_and_public_notice_identity(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            metadata["packages"][0]["name"] = "rxls-wasm"
            notice, _ = self.supply.render_notice(
                metadata,
                lock,
                "a" * 64,
                crate_name="rxls-wasm",
                manifest_label=Path("bindings/wasm/Cargo.toml"),
                notice_title="RXLS WASM THIRD-PARTY NOTICES",
            )
            sbom, _ = self.supply.render_sbom(
                metadata,
                lock,
                "a" * 64,
                crate_name="rxls-wasm",
            )

        self.assertTrue(notice.startswith("RXLS WASM THIRD-PARTY NOTICES\n"))
        self.assertIn("- Manifest: bindings/wasm/Cargo.toml", notice)
        self.assertEqual(json.loads(sbom)["metadata"]["component"]["name"], "rxls-wasm")

    def test_sbom_is_path_neutral_and_records_exact_normal_dependency_graph(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            metadata, lock = self._fixture(Path(temporary))
            rendered, summary = self.supply.render_sbom(metadata, lock, "a" * 64)

        document = json.loads(rendered)
        component_refs = {item["bom-ref"] for item in document["components"]}
        dependency_graph = {
            item["ref"]: item["dependsOn"] for item in document["dependencies"]
        }
        self.assertEqual(summary, {"components": 3, "dependency_nodes": 4})
        self.assertEqual(
            component_refs,
            {
                "pkg:cargo/rxls-render@0.1.0",
                "pkg:cargo/dep-a@1.0.0",
                "pkg:cargo/dep-b@2.0.0",
            },
        )
        self.assertEqual(
            dependency_graph["pkg:cargo/rxls-render-wasm@0.1.2"],
            ["pkg:cargo/dep-b@2.0.0", "pkg:cargo/rxls-render@0.1.0"],
        )
        self.assertEqual(
            dependency_graph["pkg:cargo/rxls-render@0.1.0"],
            ["pkg:cargo/dep-a@1.0.0"],
        )
        self.assertNotIn("build-only", rendered)
        self.assertNotIn("dev-only", rendered)
        self.assertNotIn(temporary, rendered)

    def _assert_checked_notice(self, profile: str, path: Path, rendered: str) -> None:
        # Comparing with assertEqual would print the whole notice on failure.
        checked_bytes = (ROOT / path).read_bytes()
        if b"\r" in checked_bytes or checked_bytes != rendered.encode("utf-8"):
            command = self.supply.regenerate_command("notice", profile, path)
            self.fail(self.supply.drift_message("notice", path, command))

    def _assert_notice_contains(self, expected: str, rendered: str) -> None:
        if expected not in rendered:
            self.fail(
                f"the current locked closure has no {expected!r}; if that dependency "
                "changed on purpose, update this expectation in "
                "scripts/test_render_supply_chain.py"
            )

    def test_check_failures_name_the_file_and_regeneration_command(self) -> None:
        python = "python" if self.supply.os.name == "nt" else "python3"
        cases = (
            ("notice", "render-worker", None, ""),
            ("notice", "core-wasm", Path("bindings/wasm/Cargo.toml"), ""),
            ("notice", "mcp", None, ""),
            ("sbom", "core-wasm", None, ""),
            ("sbom", "mcp", Path("other/Cargo.toml"), " --manifest-path other/Cargo.toml"),
        )
        with tempfile.TemporaryDirectory() as temporary:
            for label, profile, manifest, extra in cases:
                check = Path(temporary) / f"{label}-{profile}.txt"
                command = (
                    f"{python} scripts/render_supply_chain.py {label} "
                    f"--profile {profile}{extra} --output "
                )
                for state, payload, reason in (
                    ("missing", None, f"cannot read checked {label}"),
                    ("undecodable", b"\xff", "not valid UTF-8"),
                    ("stale", b"stale\n", "differs from the locked closure"),
                ):
                    if payload is not None:
                        check.write_bytes(payload)
                    with self.subTest(label=label, profile=profile, state=state):
                        with self.assertRaises(self.supply.SupplyChainError) as caught:
                            self.supply._write_or_check(
                                "current\n",
                                output=None,
                                check=check,
                                label=label,
                                profile=profile,
                                manifest_path=manifest,
                            )
                        message = str(caught.exception)
                        self.assertIn(reason, message)
                        self.assertIn(check.as_posix(), message)
                        self.assertIn(command, message)
                        self.assertIn("do not edit it by hand", message)
                check.write_bytes(b"current\n")
                self.supply._write_or_check(
                    "current\n", output=None, check=check, label=label, profile=profile
                )

    def test_checked_notice_matches_current_locked_production_closure(self) -> None:
        manifest = ROOT / "bindings" / "render-wasm" / "Cargo.toml"
        metadata = self.supply.cargo_metadata(manifest)
        lock, lock_sha256 = self.supply.cargo_lock(manifest)
        rendered, summary = self.supply.render_notice(metadata, lock, lock_sha256)

        self._assert_checked_notice(
            "render-worker", Path("bindings/render-wasm/THIRD_PARTY_NOTICES.txt"), rendered
        )
        self._assert_notice_contains("PACKAGE: tiny-skia 0.12.0", rendered)
        self._assert_notice_contains("PACKAGE: wasm-bindgen 0.2.131", rendered)
        self.assertNotIn("PACKAGE: subsetter ", rendered)
        self.assertNotIn("PACKAGE: rustc-hash ", rendered)
        self.assertGreater(summary["packages"], 0)
        self.assertGreater(summary["legal_texts"], 0)

    def test_checked_core_wasm_notice_matches_current_locked_production_closure(self) -> None:
        manifest = ROOT / "bindings" / "wasm" / "Cargo.toml"
        metadata = self.supply.cargo_metadata(manifest)
        lock, lock_sha256 = self.supply.cargo_lock(manifest)
        rendered, summary = self.supply.render_notice(
            metadata,
            lock,
            lock_sha256,
            crate_name="rxls-wasm",
            manifest_label=Path("bindings/wasm/Cargo.toml"),
            notice_title="RXLS WASM THIRD-PARTY NOTICES",
        )

        self._assert_checked_notice(
            "core-wasm", Path("bindings/wasm/THIRD_PARTY_NOTICES.txt"), rendered
        )
        self._assert_notice_contains("PACKAGE: wasm-bindgen 0.2.131", rendered)
        self.assertGreater(summary["packages"], 0)
        self.assertGreater(summary["legal_texts"], 0)

    def test_nested_policy_pins_local_edges_and_exact_unmaintained_exceptions(self) -> None:
        deny = tomllib.loads((ROOT / "deny.toml").read_text(encoding="utf-8"))
        binding = tomllib.loads(
            (ROOT / "bindings" / "render-wasm" / "Cargo.toml").read_text(
                encoding="utf-8"
            )
        )
        renderer = tomllib.loads(
            (ROOT / "render" / "Cargo.toml").read_text(encoding="utf-8")
        )

        self.assertIn("BSD-2-Clause", deny["licenses"]["allow"])
        exceptions = deny["advisories"]["ignore"]
        self.assertEqual(
            [
                entry["id"] if isinstance(entry, dict) else entry
                for entry in exceptions
            ],
            ["RUSTSEC-2026-0192", "RUSTSEC-2026-0206", "RUSTSEC-2026-0543"],
        )
        self.assertIn("publicly", exceptions[2]["reason"])
        core = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual(
            binding["dependencies"]["rxls"]["version"], core["package"]["version"]
        )
        self.assertEqual(
            binding["dependencies"]["rxls-render"]["version"], "0.1.0"
        )
        self.assertEqual(
            renderer["dependencies"]["rxls"]["version"], core["package"]["version"]
        )

    def test_tracked_renderer_locks_match_the_current_local_dependency_closure(self) -> None:
        core = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        lock_paths = (
            ROOT / "render" / "Cargo.lock",
            ROOT / "render" / "perf" / "Cargo.lock",
            ROOT / "render" / "fuzz" / "Cargo.lock",
            ROOT / "bindings" / "render-wasm" / "Cargo.lock",
        )
        for path in lock_paths:
            with self.subTest(path=path.relative_to(ROOT)):
                document = tomllib.loads(path.read_text(encoding="utf-8"))
                packages = document.get("package")
                self.assertIsInstance(packages, list)

                def package(name: str) -> dict:
                    matches = [
                        row
                        for row in packages
                        if isinstance(row, dict) and row.get("name") == name
                    ]
                    self.assertEqual(len(matches), 1, f"{path}: {name}")
                    return matches[0]

                self.assertEqual(
                    package("rxls").get("version"), core["package"]["version"]
                )
                renderer = package("rxls-render")
                self.assertEqual(renderer.get("version"), "0.1.0")
                if path == ROOT / "bindings" / "render-wasm" / "Cargo.lock":
                    self.assertNotIn("subsetter", renderer.get("dependencies", []))
                    self.assertIn("tiny-skia", renderer.get("dependencies", []))
                else:
                    self.assertIn("subsetter", renderer.get("dependencies", []))
                    self.assertEqual(package("subsetter").get("version"), "0.2.6")
                    self.assertEqual(package("rustc-hash").get("version"), "2.1.3")


if __name__ == "__main__":
    unittest.main()
