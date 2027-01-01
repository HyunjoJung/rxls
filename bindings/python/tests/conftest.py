"""Shared pytest fixtures for rxls Python binding tests."""

from __future__ import annotations

import base64
import os
from pathlib import Path
import shutil
import subprocess
import sys

import pytest


BINDING_ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = BINDING_ROOT.parents[1]
FIXTURES_DIR = REPO_ROOT / "tests" / "fixtures"
XLSM_B64_PATH = REPO_ROOT / "bindings" / "wasm" / "tests" / "fixtures" / "macro-enabled.xlsm.b64"


@pytest.fixture(scope="session")
def repo_root() -> Path:
    return REPO_ROOT


@pytest.fixture(scope="session")
def fixtures_dir() -> Path:
    return FIXTURES_DIR


@pytest.fixture(scope="session")
def xlsm_fixture(tmp_path_factory: pytest.TempPathFactory) -> Path:
    raw = XLSM_B64_PATH.read_text(encoding="utf-8")
    payload = base64.b64decode("".join(raw.split()))
    out = tmp_path_factory.mktemp("xlsm") / "macro-enabled.xlsm"
    out.write_bytes(payload)
    return out


@pytest.fixture(scope="session")
def native_parity_bin() -> Path:
    override = os.environ.get("RXLS_NATIVE_PARITY_BIN")
    if override:
        candidate = Path(override)
        assert candidate.is_file(), f"RXLS_NATIVE_PARITY_BIN not found: {candidate}"
        return candidate

    exe_suffix = ".exe" if sys.platform == "win32" else ""
    built = BINDING_ROOT / "target" / "debug" / "examples" / f"native_parity{exe_suffix}"
    if built.is_file():
        return built

    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.fail(
            "native_parity binary not found and cargo is unavailable; "
            "set RXLS_NATIVE_PARITY_BIN to the prebuilt native oracle executable"
        )
    subprocess.run(
        [
            cargo,
            "build",
            "--manifest-path",
            str(BINDING_ROOT / "Cargo.toml"),
            "--example",
            "native_parity",
            "--locked",
        ],
        check=True,
    )
    assert built.is_file(), f"expected compiled parity binary at {built}"
    return built
