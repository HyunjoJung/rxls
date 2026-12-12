#!/usr/bin/env python3
"""Capture and verify path-neutral hosted render-comparison tool identities."""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import ctypes
from datetime import datetime
import hashlib
import http.client
import importlib.metadata
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
from typing import Any, Callable, Sequence
import urllib.error
import urllib.request


ROOT = Path(__file__).resolve().parent
DEFAULT_LOCK = ROOT / "render-oracle-host-tools-lock.json"
REQUIREMENTS = ROOT / "render-oracle-host-requirements.txt"
LOCK_SCHEMA = "rxls.render-oracle-host-tools-lock.v2"
EVIDENCE_SCHEMA = "rxls.render-oracle-host-tools-evidence.v1"
SHA256_RE = re.compile(r"[0-9a-f]{64}\Z")
DEBIAN_PACKAGE_RE = re.compile(r"[a-z0-9][a-z0-9+.-]*(?::[a-z0-9]+)?\Z")
DEBIAN_VERSION_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9.+:~_-]*\Z")
UBUNTU_SNAPSHOT_RE = re.compile(r"20[0-9]{6}T[0-9]{6}Z\Z")
REQUIREMENT_RE = re.compile(
    r"(?P<name>[A-Za-z0-9][A-Za-z0-9_.-]*)=="
    r"(?P<version>[A-Za-z0-9][A-Za-z0-9_.+!~-]*) "
    r"--hash=sha256:(?P<sha256>[0-9a-f]{64})\Z"
)
MAX_JSON_BYTES = 16 * 1024 * 1024
MAX_FILE_BYTES = 512 * 1024 * 1024
MAX_DISTRIBUTION_FILES = 50_000
MAX_LIBRARIES = 512
MAX_APT_INSTALLED_RECORDS = 20_000
# Preinstalled runner companions with version-coupled dependencies on locked
# libraries. The matching builds are in the unchanged August Ubuntu snapshot;
# do not install these extras when they are absent from the runner.
APT_COMPANION_SOURCES = {
    "bzip2": "libbz2-1.0",
    "libc6-i386": "libc6",
    "libexpat1-dev": "libexpat1",
    "libssl-dev": "libssl3t64",
    "p11-kit": "libp11-kit0",
    "p11-kit-modules": "libp11-kit0",
    "zlib1g-dev": "zlib1g",
}
APT_RESTORATION_ATTEMPTS = 3
APT_RESTORATION_TIMEOUT_SECONDS = 30
APT_RESTORATION_DEADLINE_SECONDS = 60
MAX_APT_RESTORATION_BYTES = 4 * 1024 * 1024
# These archive hashes and sizes were authenticated against Ubuntu's signed
# 20260909T000000Z noble-updates/main/binary-amd64/Packages.xz index:
# SHA256 3720dbb6f08b7a99bb77874fb0cd41d3180ec2187f558f264f6e612698df01a7.
# Its InRelease (SHA256
# 6698bd464397e9d49eddbc978c926c63e0b23aa3f196345e1aebe93b891f24b1)
# verified with Ubuntu Archive Automatic Signing Key 2018 fingerprint
# F6ECB3762474EDA9D21B7022871920D1991BC93C. Only these already-locked
# versions are restored; this does not advance the configured apt snapshot.
APT_RESTORATIONS = tuple(
    {
        "name": name,
        "version": "1.20.1-6ubuntu2.8",
        "architecture": "amd64",
        "bytes": size,
        "sha256": digest,
        "url": (
            "https://snapshot.ubuntu.com/ubuntu/20260909T000000Z/"
            f"pool/main/k/krb5/{name}_1.20.1-6ubuntu2.8_amd64.deb"
        ),
    }
    for name, size, digest in (
        ("libgssapi-krb5-2", 142680,
         "6cd99ec16ae12eb465712f950e43eaf03a8d2a6ab24c00178df56470d5343b66"),
        ("libk5crypto3", 81946,
         "48f689737191cfafaf3c158e9b07d6448f9e6217ad7abbaacc4f96dc95403fa2"),
        ("libkrb5-3", 347620,
         "63ab8110daea359f55d8135d395de198257acb1f948500c561745addddfece4c"),
        ("libkrb5support0", 34688,
         "cee1efc93d4ce4a97db756269824b5a2b90d2cb993cd76102432db60890819fc"),
    )
)
# Exact packages in the captured closure missing from the August snapshot.
# Their SHA256 and size fields come from 20261119T000000Z signed amd64
# main indices. The common Ubuntu archive key protects both InRelease files:
# noble-security InRelease: 92fde223e2612e7d5d715bdac5abb4af07543899af1b919048811c5ffdb450d9
# main/binary-amd64/Packages.xz: 42f18dd99fd49a29c0c9c834ef2853f6c370e46da86eae5b7290558ded68a597
# noble-updates InRelease: dc5bcae8f20f2430cdcbfb712573ada0914bd457096eeea5daf7ffdb6d273356
# main/binary-amd64/Packages.xz: 255b8cf4b02fa3849a757351f4ed707c48c5b7db4f2dc0d2137dac7c9e834c60
APT_RESTORATIONS += tuple(
    {
        "name": name,
        "version": version,
        "architecture": "amd64",
        "bytes": size,
        "sha256": digest,
        "url": f"https://snapshot.ubuntu.com/ubuntu/20261119T000000Z/{filename}",
    }
    for name, version, size, filename, digest in (
        ("bzip2", "1.0.8-5.1ubuntu0.1", 34560,
         "pool/main/b/bzip2/bzip2_1.0.8-5.1ubuntu0.1_amd64.deb",
         "60fb79214dd8366fa39d7e69911294e72b9f1a4425a3d22f211359c8626e4b9e"),
        ("libbrotli1", "1.1.0-2ubuntu0.1", 330968,
         "pool/main/b/brotli/libbrotli1_1.1.0-2ubuntu0.1_amd64.deb",
         "70b188a86d81f30d7510aab30e25d638ed5037dded6691af1533952b71ac61de"),
        ("libbz2-1.0", "1.0.8-5.1ubuntu0.1", 34562,
         "pool/main/b/bzip2/libbz2-1.0_1.0.8-5.1ubuntu0.1_amd64.deb",
         "36ee08b00b1ee5018b2fce02881b7d2d73c9b4e32990bde3388400d86c48126a"),
        ("libc-bin", "2.39-0ubuntu8.12", 681714,
         "pool/main/g/glibc/libc-bin_2.39-0ubuntu8.12_amd64.deb",
         "22f0393621e72ed1b53d228ee332180269182b5445761c7d7b74f5cba75a1dd6"),
        ("libc-dev-bin", "2.39-0ubuntu8.12", 20450,
         "pool/main/g/glibc/libc-dev-bin_2.39-0ubuntu8.12_amd64.deb",
         "74ac21dab2a0a6524a2cf9de623adf1bb1f7d9b672e6b0f70adec0c40452bae3"),
        ("libc6", "2.39-0ubuntu8.12", 3264258,
         "pool/main/g/glibc/libc6_2.39-0ubuntu8.12_amd64.deb",
         "d821b41fc59cb4978ecd53bc83e5c964ac15d305c8d2ac4c8a35aebe55010fb9"),
        ("libc6-dev", "2.39-0ubuntu8.12", 2124506,
         "pool/main/g/glibc/libc6-dev_2.39-0ubuntu8.12_amd64.deb",
         "d81dd6dc9d515762cc93f338efa6219252acf3e2e87b5b89dd7dc517741e6eed"),
        ("libc6-i386", "2.39-0ubuntu8.12", 2786812,
         "pool/main/g/glibc/libc6-i386_2.39-0ubuntu8.12_amd64.deb",
         "f3357fcee4a907404f5231381834cf31647326496d5bb4259338a717b3544c89"),
        ("libcurl3t64-gnutls", "8.5.0-2ubuntu10.16", 336534,
         "pool/main/c/curl/libcurl3t64-gnutls_8.5.0-2ubuntu10.16_amd64.deb",
         "f3993897876cd03ea10941c9b364965ff95d0226459f31f6c5f5b93562c80798"),
        ("libexpat1", "2.6.1-2ubuntu0.6", 98940,
         "pool/main/e/expat/libexpat1_2.6.1-2ubuntu0.6_amd64.deb",
         "494b8e672f722130c6bca6a7bc4cc31a43ca891a31d60d868bfdd699a3c20b13"),
        ("libexpat1-dev", "2.6.1-2ubuntu0.6", 146542,
         "pool/main/e/expat/libexpat1-dev_2.6.1-2ubuntu0.6_amd64.deb",
         "87281ce46d74f261caff4ac404fe5af7b07f185d305246fef81797ddc20fa9f8"),
        ("libfreetype6", "2.13.2+dfsg-1ubuntu0.2", 402610,
         "pool/main/f/freetype/libfreetype6_2.13.2+dfsg-1ubuntu0.2_amd64.deb",
         "8c6d3bac5a6197fa2f48b2d56f04f3ffecaa7082eeab91b0939f97a40adc88a6"),
        ("libgssapi-krb5-2", "1.20.1-6ubuntu2.10", 142830,
         "pool/main/k/krb5/libgssapi-krb5-2_1.20.1-6ubuntu2.10_amd64.deb",
         "0d4a0187bcdbbe3e6a10bfa574100087d12052d0d0ef28614fd6210021c587b2"),
        ("libk5crypto3", "1.20.1-6ubuntu2.10", 81944,
         "pool/main/k/krb5/libk5crypto3_1.20.1-6ubuntu2.10_amd64.deb",
         "273f7cc95a68d927d7f71c3e78b7717a16a8d86e646a206bae7bf797150ae9db"),
        ("libkrb5-3", "1.20.1-6ubuntu2.10", 347568,
         "pool/main/k/krb5/libkrb5-3_1.20.1-6ubuntu2.10_amd64.deb",
         "60b48c5a3233f1d8caba30d6573edc8e131911ab6d63adcd664f7cbe62708362"),
        ("libkrb5support0", "1.20.1-6ubuntu2.10", 34942,
         "pool/main/k/krb5/libkrb5support0_1.20.1-6ubuntu2.10_amd64.deb",
         "9224ede3246a82a845ea97652ecfae57f88e8d8f520d8a186f9157167574fb34"),
        ("liblzma5", "5.6.1+really5.4.5-1ubuntu0.4", 127704,
         "pool/main/x/xz-utils/liblzma5_5.6.1+really5.4.5-1ubuntu0.4_amd64.deb",
         "5bcf5da2339331e21d3f42a831e82c61c54c6b2f29804010e8d59abd0ae52167"),
        ("libnss3", "2:3.98-1ubuntu0.3", 1444912,
         "pool/main/n/nss/libnss3_3.98-1ubuntu0.3_amd64.deb",
         "e11fdf8c09a068d0f0c3fd90ed971253dfed7227cc20d3d487fd615d4771f1bb"),
        ("libp11-kit0", "0.25.3-4ubuntu2.2", 297270,
         "pool/main/p/p11-kit/libp11-kit0_0.25.3-4ubuntu2.2_amd64.deb",
         "e7c58aeac19d89f5f1492dfaa52b8623bcd56edc40983f5243ad56d94f477bf2"),
        ("libpng16-16t64", "1.6.43-5ubuntu0.7", 188998,
         "pool/main/libp/libpng1.6/libpng16-16t64_1.6.43-5ubuntu0.7_amd64.deb",
         "863d6abb089b2820ceba98e6b18f06eaacc55f9b05827001e7b4021a9a7b246c"),
        ("libssh-4", "0.10.6-2ubuntu0.5", 191284,
         "pool/main/libs/libssh/libssh-4_0.10.6-2ubuntu0.5_amd64.deb",
         "2448ce5f99e49721d12f8b227f2472dd08ed7a78184dd819fd03a42693024a16"),
        ("libssl-dev", "3.0.13-0ubuntu3.16", 2408684,
         "pool/main/o/openssl/libssl-dev_3.0.13-0ubuntu3.16_amd64.deb",
         "2b4734df0475e305ac03abb0a2cc5659651ed37ef02d967a1c4033a154cf714b"),
        ("libssl3t64", "3.0.13-0ubuntu3.16", 1945300,
         "pool/main/o/openssl/libssl3t64_3.0.13-0ubuntu3.16_amd64.deb",
         "219f43b1cd836a4da550938db5fda93160d269d39a4edcf1f1ce698a470db797"),
        ("libx11-6", "2:1.8.7-1ubuntu0.1", 653072,
         "pool/main/libx/libx11/libx11-6_1.8.7-1ubuntu0.1_amd64.deb",
         "9102f73477081a9a57994c80587ca9760341f644ed51bdfa46f2248083d418b3"),
        ("p11-kit", "0.25.3-4ubuntu2.2", 141392,
         "pool/main/p/p11-kit/p11-kit_0.25.3-4ubuntu2.2_amd64.deb",
         "78f36f206d13cc5846e573e0036145ffa5288d90d77097749849811d9df8cfdc"),
        ("p11-kit-modules", "0.25.3-4ubuntu2.2", 328846,
         "pool/main/p/p11-kit/p11-kit-modules_0.25.3-4ubuntu2.2_amd64.deb",
         "02a6d3b652fdfdc2b003464121e29027b2459cb4131c72d85de1d97582d5aaa7"),
        ("zlib1g", "1:1.3.dfsg-3.1ubuntu2.3", 63158,
         "pool/main/z/zlib/zlib1g_1.3.dfsg-3.1ubuntu2.3_amd64.deb",
         "376249c8de139568221dbb242318cc8cb8f02299e3a62b7432948e1754fbddf9"),
        ("zlib1g-dev", "1:1.3.dfsg-3.1ubuntu2.3", 894134,
         "pool/main/z/zlib/zlib1g-dev_1.3.dfsg-3.1ubuntu2.3_amd64.deb",
         "419902a649e1078f24596cdf31ced9c839519828790f59888056fcdcd58e8a28"),
    )
)
EXPECTED_LOCK_KEYS = {
    "cairo",
    "expected_identity",
    "platform",
    "poppler",
    "python",
    "schema",
    "ubuntu_apt",
}


class HostToolError(RuntimeError):
    """A stable fail-closed hosted-tool validation error."""


def canonical_json_bytes(value: object) -> bytes:
    return (json.dumps(value, indent=2, sort_keys=True) + "\n").encode("utf-8")


def sha256_bytes(payload: bytes) -> str:
    return hashlib.sha256(payload).hexdigest()


def read_bounded(path: Path, limit: int, code: str) -> bytes:
    try:
        metadata = path.lstat()
        if path.is_symlink() or not path.is_file() or metadata.st_size > limit:
            raise HostToolError(code)
        return path.read_bytes()
    except OSError as error:
        raise HostToolError(code) from error


def file_fact(path: Path) -> dict[str, object]:
    payload = read_bounded(path, MAX_FILE_BYTES, "identity_file")
    return {"bytes": len(payload), "sha256": sha256_bytes(payload)}


def exact_keys(value: object, keys: set[str], code: str) -> dict[str, Any]:
    if not isinstance(value, dict) or set(value) != keys:
        raise HostToolError(code)
    return value


def safe_text(value: object, code: str, *, maximum: int = 256) -> str:
    if (
        not isinstance(value, str)
        or not value
        or len(value) > maximum
        or any(character < " " or character == "\x7f" for character in value)
        or "/" in value
        or "\\" in value
        or value.lower().startswith("file:")
    ):
        raise HostToolError(code)
    return value


def sha256_value(value: object, code: str) -> str:
    if not isinstance(value, str) or SHA256_RE.fullmatch(value) is None:
        raise HostToolError(code)
    return value


def positive_int(value: object, code: str, maximum: int = 2**40) -> int:
    if not isinstance(value, int) or isinstance(value, bool) or not 0 < value <= maximum:
        raise HostToolError(code)
    return value


def canonical_name(value: str) -> str:
    return re.sub(r"[-_.]+", "-", value).lower()


def parse_requirements(payload: bytes) -> dict[str, tuple[str, str]]:
    try:
        text = payload.decode("utf-8")
    except UnicodeDecodeError as error:
        raise HostToolError("requirements_encoding") from error
    if not text.endswith("\n") or "\r" in text:
        raise HostToolError("requirements_newline")
    rows: dict[str, tuple[str, str]] = {}
    for line in text.splitlines():
        match = REQUIREMENT_RE.fullmatch(line)
        if match is None:
            raise HostToolError("requirements_line")
        name = canonical_name(match.group("name"))
        if name in rows:
            raise HostToolError("requirements_duplicate")
        rows[name] = (match.group("version"), match.group("sha256"))
    if not rows:
        raise HostToolError("requirements_empty")
    return rows


def validate_fact(value: object, code: str) -> dict[str, Any]:
    row = exact_keys(value, {"bytes", "sha256"}, code)
    positive_int(row["bytes"], code)
    sha256_value(row["sha256"], code)
    return row


def validate_package_fact(value: object, code: str) -> dict[str, Any]:
    row = exact_keys(
        value,
        {"bytes", "name", "package_name", "package_version", "sha256"},
        code,
    )
    positive_int(row["bytes"], code)
    safe_text(row["name"], code)
    package_name = safe_text(row["package_name"], code)
    package_version = safe_text(row["package_version"], code)
    if (
        DEBIAN_PACKAGE_RE.fullmatch(package_name) is None
        or DEBIAN_VERSION_RE.fullmatch(package_version) is None
    ):
        raise HostToolError(code)
    sha256_value(row["sha256"], code)
    return row


def validate_provider_fact(value: object, code: str) -> dict[str, Any]:
    row = exact_keys(
        value,
        {"bytes", "name", "provider", "provider_version", "sha256"},
        code,
    )
    positive_int(row["bytes"], code)
    safe_text(row["name"], code)
    provider = safe_text(row["provider"], code)
    provider_version = safe_text(row["provider_version"], code)
    if provider != "cpython" and DEBIAN_PACKAGE_RE.fullmatch(provider) is None:
        raise HostToolError(code)
    if DEBIAN_VERSION_RE.fullmatch(provider_version) is None:
        raise HostToolError(code)
    sha256_value(row["sha256"], code)
    return row


def validate_named_rows(
    value: object,
    code: str,
    validator: Callable[[object, str], dict[str, Any]],
) -> list[dict[str, Any]]:
    if not isinstance(value, list) or not value or len(value) > MAX_LIBRARIES:
        raise HostToolError(code)
    rows = [validator(row, code) for row in value]
    names = [safe_text(row.get("name"), code) for row in rows]
    if names != sorted(names) or len(names) != len(set(names)):
        raise HostToolError(code)
    return rows


def validate_platform(value: object, expected: dict[str, str]) -> dict[str, Any]:
    row = exact_keys(value, {"machine", "system"}, "identity_platform")
    if row != expected:
        raise HostToolError("identity_platform")
    return row


def validate_python_identity(
    value: object, python_lock: dict[str, Any]
) -> dict[str, Any]:
    row = exact_keys(
        value,
        {
            "distributions",
            "executable",
            "implementation",
            "native_libraries",
            "version",
        },
        "identity_python",
    )
    if (
        row["implementation"] != python_lock["implementation"]
        or row["version"] != python_lock["version"]
    ):
        raise HostToolError("identity_python_version")
    validate_fact(row["executable"], "identity_python_executable")
    distributions = row["distributions"]
    if not isinstance(distributions, list) or not distributions:
        raise HostToolError("identity_python_distributions")
    expected = python_lock["distributions"]
    if len(distributions) != len(expected):
        raise HostToolError("identity_python_distributions")
    names: list[str] = []
    for actual, locked in zip(distributions, expected):
        item = exact_keys(
            actual,
            {
                "installed_bytes",
                "installed_files",
                "installed_sha256",
                "name",
                "version",
                "wheel_bytes",
                "wheel_sha256",
            },
            "identity_python_distribution",
        )
        name = safe_text(item["name"], "identity_python_distribution")
        names.append(name)
        if name != locked["name"] or item["version"] != locked["version"]:
            raise HostToolError("identity_python_distribution")
        positive_int(item["installed_bytes"], "identity_python_distribution")
        positive_int(
            item["installed_files"],
            "identity_python_distribution",
            MAX_DISTRIBUTION_FILES,
        )
        sha256_value(item["installed_sha256"], "identity_python_distribution")
        if (
            item["wheel_bytes"] != locked["wheel"]["bytes"]
            or item["wheel_sha256"] != locked["wheel"]["sha256"]
        ):
            raise HostToolError("identity_python_wheel")
    if names != sorted(names) or len(names) != len(set(names)):
        raise HostToolError("identity_python_distributions")
    validate_named_rows(
        row["native_libraries"],
        "identity_python_libraries",
        validate_provider_fact,
    )
    return row


def validate_poppler_identity(
    value: object, poppler_lock: dict[str, Any]
) -> dict[str, Any]:
    row = exact_keys(
        value, {"executables", "native_libraries"}, "identity_poppler"
    )
    executables = row["executables"]
    if not isinstance(executables, list) or len(executables) != len(
        poppler_lock["executables"]
    ):
        raise HostToolError("identity_poppler_executables")
    names: list[str] = []
    for item in executables:
        executable = exact_keys(
            item,
            {
                "bytes",
                "name",
                "package_name",
                "package_version",
                "sha256",
                "version",
            },
            "identity_poppler_executable",
        )
        positive_int(executable["bytes"], "identity_poppler_executable")
        name = safe_text(executable["name"], "identity_poppler_executable")
        names.append(name)
        package_name = safe_text(
            executable["package_name"], "identity_poppler_executable"
        )
        package_version = safe_text(
            executable["package_version"], "identity_poppler_executable"
        )
        if (
            DEBIAN_PACKAGE_RE.fullmatch(package_name) is None
            or DEBIAN_VERSION_RE.fullmatch(package_version) is None
        ):
            raise HostToolError("identity_poppler_executable")
        sha256_value(executable["sha256"], "identity_poppler_executable")
        safe_text(executable["version"], "identity_poppler_executable")
    if names != poppler_lock["executables"]:
        raise HostToolError("identity_poppler_executables")
    validate_named_rows(
        row["native_libraries"],
        "identity_poppler_libraries",
        validate_package_fact,
    )
    return row


def validate_cairo_identity(value: object, cairo_lock: dict[str, Any]) -> dict[str, Any]:
    row = exact_keys(
        value, {"library", "native_libraries", "version"}, "identity_cairo"
    )
    library = validate_package_fact(row["library"], "identity_cairo_library")
    if library["name"] != cairo_lock["soname"]:
        raise HostToolError("identity_cairo_library")
    libraries = validate_named_rows(
        row["native_libraries"], "identity_cairo_libraries", validate_package_fact
    )
    if not any(
        {
            key: candidate[key]
            for key in ("bytes", "package_name", "package_version", "sha256")
        }
        == {
            key: library[key]
            for key in ("bytes", "package_name", "package_version", "sha256")
        }
        for candidate in libraries
    ):
        raise HostToolError("identity_cairo_library")
    safe_text(row["version"], "identity_cairo_version")
    return row


def validate_identity(value: object, lock: dict[str, Any]) -> dict[str, Any]:
    row = exact_keys(
        value, {"cairo", "platform", "poppler", "python"}, "identity_keys"
    )
    validate_platform(row["platform"], lock["platform"])
    validate_python_identity(row["python"], lock["python"])
    validate_poppler_identity(row["poppler"], lock["poppler"])
    validate_cairo_identity(row["cairo"], lock["cairo"])
    reject_path_strings(row)
    return row


def validate_lock(document: object, requirements_payload: bytes) -> dict[str, Any]:
    row = exact_keys(document, EXPECTED_LOCK_KEYS, "lock_keys")
    if row.get("schema") != LOCK_SCHEMA:
        raise HostToolError("lock_schema")
    platform_row = exact_keys(row["platform"], {"machine", "system"}, "lock_platform")
    if platform_row != {"machine": "x86_64", "system": "linux"}:
        raise HostToolError("lock_platform")
    if row["cairo"] != {"soname": "libcairo.so.2"}:
        raise HostToolError("lock_cairo")
    poppler = exact_keys(row["poppler"], {"executables"}, "lock_poppler")
    if poppler["executables"] != ["pdffonts", "pdfinfo", "pdftoppm", "pdftotext"]:
        raise HostToolError("lock_poppler")
    ubuntu_apt = exact_keys(
        row["ubuntu_apt"],
        {
            "architecture",
            "bootstrap_packages",
            "components",
            "snapshot",
            "suites",
        },
        "lock_ubuntu_apt",
    )
    if (
        ubuntu_apt["architecture"] != "amd64"
        or ubuntu_apt["components"] != ["main", "universe"]
        or ubuntu_apt["suites"]
        != ["noble", "noble-updates", "noble-security"]
    ):
        raise HostToolError("lock_ubuntu_apt")
    snapshot = safe_text(ubuntu_apt["snapshot"], "lock_ubuntu_snapshot")
    if UBUNTU_SNAPSHOT_RE.fullmatch(snapshot) is None:
        raise HostToolError("lock_ubuntu_snapshot")
    try:
        datetime.strptime(snapshot, "%Y%m%dT%H%M%SZ")
    except ValueError as error:
        raise HostToolError("lock_ubuntu_snapshot") from error
    bootstrap_packages = ubuntu_apt["bootstrap_packages"]
    if not isinstance(bootstrap_packages, list) or len(bootstrap_packages) != 3:
        raise HostToolError("lock_ubuntu_bootstrap_packages")
    bootstrap_pairs: list[tuple[str, str]] = []
    for item in bootstrap_packages:
        package = exact_keys(
            item, {"name", "version"}, "lock_ubuntu_bootstrap_package"
        )
        name = safe_text(package["name"], "lock_ubuntu_bootstrap_package")
        version = safe_text(package["version"], "lock_ubuntu_bootstrap_package")
        if (
            DEBIAN_PACKAGE_RE.fullmatch(name) is None
            or DEBIAN_VERSION_RE.fullmatch(version) is None
        ):
            raise HostToolError("lock_ubuntu_bootstrap_package")
        bootstrap_pairs.append((name, version))
    if bootstrap_pairs != sorted(bootstrap_pairs) or len(set(bootstrap_pairs)) != 3:
        raise HostToolError("lock_ubuntu_bootstrap_packages")
    python = exact_keys(
        row["python"],
        {"distributions", "implementation", "requirements", "version"},
        "lock_python",
    )
    if python["implementation"] != "cpython" or python["version"] != "3.13.14":
        raise HostToolError("lock_python")
    requirements = exact_keys(
        python["requirements"], {"bytes", "sha256"}, "lock_requirements"
    )
    if (
        requirements["bytes"] != len(requirements_payload)
        or requirements["sha256"] != sha256_bytes(requirements_payload)
    ):
        raise HostToolError("lock_requirements_identity")
    parsed = parse_requirements(requirements_payload)
    distributions = python["distributions"]
    if not isinstance(distributions, list) or not distributions or len(distributions) > 64:
        raise HostToolError("lock_distributions")
    names: list[str] = []
    for item in distributions:
        distribution = exact_keys(
            item, {"name", "version", "wheel"}, "lock_distribution"
        )
        name = safe_text(distribution["name"], "lock_distribution")
        if canonical_name(name) != name:
            raise HostToolError("lock_distribution")
        names.append(name)
        version = safe_text(distribution["version"], "lock_distribution")
        wheel = exact_keys(
            distribution["wheel"],
            {"bytes", "filename", "sha256"},
            "lock_wheel",
        )
        positive_int(wheel["bytes"], "lock_wheel")
        filename = safe_text(wheel["filename"], "lock_wheel", maximum=512)
        if not filename.endswith(".whl") or Path(filename).name != filename:
            raise HostToolError("lock_wheel")
        digest = sha256_value(wheel["sha256"], "lock_wheel")
        if parsed.get(name) != (version, digest):
            raise HostToolError("lock_requirement_closure")
    if names != sorted(names) or len(names) != len(set(names)) or set(names) != set(parsed):
        raise HostToolError("lock_requirement_closure")
    expected = row["expected_identity"]
    if expected is not None:
        validate_identity(expected, row)
        expected_runtime_pairs = {
            (
                expected["cairo"]["library"]["package_name"],
                expected["cairo"]["library"]["package_version"],
            ),
            *{
                (item["package_name"], item["package_version"])
                for item in expected["poppler"]["executables"]
            },
        }
        libc_versions = {
            item["package_version"]
            for item in expected["poppler"]["native_libraries"]
            if item["package_name"] == "libc6:amd64"
        }
        if len(libc_versions) != 1:
            raise HostToolError("lock_ubuntu_bootstrap_identity")
        expected_bootstrap_pairs = {
            *expected_runtime_pairs,
            ("libc6-dev:amd64", next(iter(libc_versions))),
        }
        if set(bootstrap_pairs) != expected_bootstrap_pairs:
            raise HostToolError("lock_ubuntu_bootstrap_identity")
    return row


def load_lock(path: Path = DEFAULT_LOCK) -> tuple[dict[str, Any], bytes]:
    lock_payload = read_bounded(path, MAX_JSON_BYTES, "lock_unreadable")
    requirements_payload = read_bounded(
        REQUIREMENTS, MAX_JSON_BYTES, "requirements_unreadable"
    )
    try:
        document = json.loads(lock_payload)
    except json.JSONDecodeError as error:
        raise HostToolError("lock_unreadable") from error
    return validate_lock(document, requirements_payload), lock_payload


def run_text(command: Sequence[str], code: str) -> str:
    try:
        result = subprocess.run(
            list(command),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
            timeout=15,
            env={**os.environ, "LANG": "C", "LC_ALL": "C"},
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise HostToolError(code) from error
    output = result.stdout + result.stderr
    if result.returncode != 0 or len(output) > 4 * 1024 * 1024:
        raise HostToolError(code)
    try:
        return output.decode("utf-8")
    except UnicodeDecodeError as error:
        raise HostToolError(code) from error


def resolve_executable(name: str) -> Path:
    located = shutil.which(name)
    if located is None:
        raise HostToolError("executable_missing")
    try:
        path = Path(located).resolve(strict=True)
    except OSError as error:
        raise HostToolError("executable_missing") from error
    if not path.is_file():
        raise HostToolError("executable_missing")
    return path


def package_identity(path: Path) -> tuple[str, str]:
    candidates = [str(path)]
    raw = str(path)
    if raw.startswith("/usr/"):
        candidates.append(raw[4:])
    elif raw.startswith(("/lib/", "/lib64/", "/bin/", "/sbin/")):
        candidates.append("/usr" + raw)
    package: str | None = None
    for candidate in candidates:
        try:
            output = run_text(["dpkg-query", "--search", candidate], "package_search")
        except HostToolError:
            continue
        first = next((line for line in output.splitlines() if ": " in line), "")
        if first:
            package = first.split(": ", 1)[0]
            break
    if package is None:
        raise HostToolError("package_owner_missing")
    output = run_text(
        [
            "dpkg-query",
            "--show",
            "--showformat=${binary:Package}\t${Version}",
            package,
        ],
        "package_version",
    )
    fields = output.strip().split("\t")
    if len(fields) != 2:
        raise HostToolError("package_version")
    return (
        safe_text(fields[0], "package_version"),
        safe_text(fields[1], "package_version"),
    )


def package_file_fact(path: Path) -> dict[str, object]:
    fact = file_fact(path)
    package_name, package_version = package_identity(path)
    return {
        **fact,
        "name": path.name,
        "package_name": package_name,
        "package_version": package_version,
    }


def ldd_paths(path: Path) -> list[Path]:
    output = run_text(["ldd", str(path)], "ldd_failed")
    if "not found" in output:
        raise HostToolError("ldd_missing")
    paths: set[Path] = set()
    for line in output.splitlines():
        match = re.search(r"(?:=>\s+)?(/[^\s(]+)\s+\(0x[0-9a-fA-F]+\)", line)
        if match is None:
            continue
        try:
            candidate = Path(match.group(1)).resolve(strict=True)
        except OSError as error:
            raise HostToolError("ldd_path") from error
        if not candidate.is_file():
            raise HostToolError("ldd_path")
        paths.add(candidate)
    if not paths or len(paths) > MAX_LIBRARIES:
        raise HostToolError("ldd_paths")
    return sorted(paths, key=lambda item: (item.name, str(item)))


def library_facts(paths: Sequence[Path]) -> list[dict[str, object]]:
    rows: dict[str, dict[str, object]] = {}
    for path in paths:
        fact = package_file_fact(path)
        name = str(fact["name"])
        previous = rows.get(name)
        if previous is not None and previous != fact:
            raise HostToolError("library_name_collision")
        rows[name] = fact
    return [rows[name] for name in sorted(rows)]


def python_library_facts(
    paths: Sequence[Path], python_version: str
) -> list[dict[str, object]]:
    rows: dict[str, dict[str, object]] = {}
    for path in paths:
        fact = file_fact(path)
        try:
            provider, provider_version = package_identity(path)
        except HostToolError as error:
            if str(error) != "package_owner_missing":
                raise
            provider = "cpython"
            provider_version = python_version
        row = {
            **fact,
            "name": path.name,
            "provider": provider,
            "provider_version": provider_version,
        }
        previous = rows.get(path.name)
        if previous is not None and previous != row:
            raise HostToolError("library_name_collision")
        rows[path.name] = row
    return [rows[name] for name in sorted(rows)]


def executable_identity(name: str) -> tuple[dict[str, object], Path]:
    path = resolve_executable(name)
    output = run_text([str(path), "-v"], "executable_version")
    version = next((line.strip() for line in output.splitlines() if line.strip()), "")
    package_name, package_version = package_identity(path)
    return (
        {
            **file_fact(path),
            "name": name,
            "package_name": package_name,
            "package_version": package_version,
            "version": safe_text(version, "executable_version"),
        },
        path,
    )


def resolve_cairo(soname: str) -> Path:
    output = run_text(["ldconfig", "-p"], "ldconfig")
    candidates: set[Path] = set()
    for line in output.splitlines():
        match = re.match(
            rf"\s*{re.escape(soname)}\s+\([^)]*x86-64[^)]*\)\s+=>\s+(\S+)\s*$",
            line,
        )
        if match is None:
            continue
        try:
            candidate = Path(match.group(1)).resolve(strict=True)
        except OSError as error:
            raise HostToolError("cairo_library") from error
        candidates.add(candidate)
    if len(candidates) != 1:
        raise HostToolError("cairo_library")
    path = next(iter(candidates))
    if path.name != soname and not Path(str(path)).name.startswith("libcairo.so."):
        raise HostToolError("cairo_library")
    return path


def cairo_version(path: Path) -> str:
    try:
        library = ctypes.CDLL(str(path))
        function = library.cairo_version_string
        function.restype = ctypes.c_char_p
        raw = function()
        version = raw.decode("ascii") if raw is not None else ""
    except (AttributeError, OSError, UnicodeDecodeError) as error:
        raise HostToolError("cairo_version") from error
    return safe_text(version, "cairo_version")


def distribution_identity(locked: dict[str, Any]) -> dict[str, object]:
    try:
        distribution = importlib.metadata.distribution(locked["name"])
    except importlib.metadata.PackageNotFoundError as error:
        raise HostToolError("distribution_missing") from error
    if distribution.version != locked["version"]:
        raise HostToolError("distribution_version")
    files = distribution.files
    if files is None or not files or len(files) > MAX_DISTRIBUTION_FILES:
        raise HostToolError("distribution_files")
    facts: list[dict[str, object]] = []
    total = 0
    for item in files:
        relative = PurePosixPath(str(item).replace("\\", "/"))
        if ".." in relative.parts or relative.suffix == ".pyc" or "__pycache__" in relative.parts:
            continue
        try:
            path = Path(distribution.locate_file(item)).resolve(strict=True)
        except OSError as error:
            raise HostToolError("distribution_file") from error
        if not path.is_file():
            raise HostToolError("distribution_file")
        fact = file_fact(path)
        total += int(fact["bytes"])
        if total > 2**40:
            raise HostToolError("distribution_size")
        facts.append({"name": relative.as_posix(), **fact})
    if not facts:
        raise HostToolError("distribution_files")
    facts.sort(key=lambda item: str(item["name"]))
    wheel = locked["wheel"]
    return {
        "installed_bytes": total,
        "installed_files": len(facts),
        "installed_sha256": sha256_bytes(canonical_json_bytes(facts)),
        "name": locked["name"],
        "version": locked["version"],
        "wheel_bytes": wheel["bytes"],
        "wheel_sha256": wheel["sha256"],
    }


def normalize_machine(value: str) -> str:
    return "x86_64" if value.lower() in {"amd64", "x86_64"} else value.lower()


def capture_identity(lock: dict[str, Any], scope: str) -> dict[str, Any]:
    if scope not in {"all", "poppler"}:
        raise HostToolError("scope")
    actual_platform = {
        "machine": normalize_machine(platform.machine()),
        "system": platform.system().lower(),
    }
    if actual_platform != lock["platform"]:
        raise HostToolError("capture_platform")

    executable_rows: list[dict[str, object]] = []
    poppler_libraries: set[Path] = set()
    for name in lock["poppler"]["executables"]:
        identity, path = executable_identity(name)
        executable_rows.append(identity)
        poppler_libraries.update(ldd_paths(path))

    poppler_identity = {
        "platform": actual_platform,
        "poppler": {
            "executables": executable_rows,
            "native_libraries": library_facts(sorted(poppler_libraries)),
        },
    }
    if scope == "poppler":
        return validate_scoped_identity(poppler_identity, lock, scope)

    python_version = platform.python_version()
    if (
        sys.implementation.name != lock["python"]["implementation"]
        or python_version != lock["python"]["version"]
    ):
        raise HostToolError("capture_python_version")
    try:
        python_path = Path(sys.executable).resolve(strict=True)
    except OSError as error:
        raise HostToolError("capture_python") from error

    cairo_path = resolve_cairo(lock["cairo"]["soname"])
    cairo_paths = {cairo_path, *ldd_paths(cairo_path)}
    cairo_library = package_file_fact(cairo_path)
    cairo_library["name"] = lock["cairo"]["soname"]
    identity = {
        "cairo": {
            "library": cairo_library,
            "native_libraries": library_facts(sorted(cairo_paths)),
            "version": cairo_version(cairo_path),
        },
        **poppler_identity,
        "python": {
            "distributions": [
                distribution_identity(item)
                for item in lock["python"]["distributions"]
            ],
            "executable": file_fact(python_path),
            "implementation": sys.implementation.name,
            "native_libraries": python_library_facts(
                ldd_paths(python_path), python_version
            ),
            "version": python_version,
        },
    }
    return validate_scoped_identity(identity, lock, scope)


def reject_path_strings(value: object) -> None:
    if isinstance(value, dict):
        for item in value.values():
            reject_path_strings(item)
    elif isinstance(value, list):
        for item in value:
            reject_path_strings(item)
    elif isinstance(value, str):
        safe_text(value, "pathful_evidence", maximum=4096)


def scoped_identity(identity: dict[str, Any], scope: str) -> dict[str, Any]:
    if scope == "all":
        return identity
    if scope == "poppler":
        return {"platform": identity["platform"], "poppler": identity["poppler"]}
    raise HostToolError("scope")


#: Packages recorded as provenance but excluded from the identity equality
#: requirement.
#:
#: ``libc6`` supplies the C runtime and the dynamic loader — ``libc.so.6``,
#: ``ld-linux-x86-64.so.2``, ``libm.so.6`` and ``libresolv.so.2``.  The
#: distribution advances it for security independently of anything that decides
#: rendering or measurement, and the runner image tracks those updates, so
#: requiring its digests to match pins the oracle to a security posture rather
#: than to a measurement.  Every library that can change output — freetype,
#: fontconfig, pixman, cairo, poppler itself, the image codecs, zlib — stays
#: fully pinned, as do all four Poppler executables and the cairo library.
#:
#: The captured identity written to the evidence document is never filtered, so
#: the observed runtime remains auditable.
IDENTITY_PROVENANCE_ONLY_PACKAGES = frozenset({"libc6:amd64"})


def identity_mismatch_report(
    expected: dict[str, Any], actual: dict[str, Any]
) -> list[str]:
    """Name the entries that differ, without emitting their digests.

    A bare ``host_identity_mismatch`` cannot be acted on: the operator cannot
    tell an incidental distribution bump apart from a real change to a tool that
    decides output.  This reports which section and which named entry moved, and
    for packaged entries the two package versions, so drift can be classified
    without exporting file digests into the log.
    """

    lines: list[str] = []
    for section in sorted(set(expected) | set(actual)):
        before, after = expected.get(section), actual.get(section)
        if before == after:
            continue
        if not isinstance(before, dict) or not isinstance(after, dict):
            lines.append(f"{section}: section present on one side only")
            continue
        for field in sorted(set(before) | set(after)):
            left, right = before.get(field), after.get(field)
            if left == right:
                continue
            if isinstance(left, list) and isinstance(right, list):
                index = {row.get("name"): row for row in left if isinstance(row, dict)}
                other = {row.get("name"): row for row in right if isinstance(row, dict)}
                for name in sorted(set(index) | set(other)):
                    a, b = index.get(name), other.get(name)
                    if a == b:
                        continue
                    if a is None or b is None:
                        side = "expected" if b is None else "observed"
                        lines.append(f"{section}.{field}: {name} only in {side}")
                        continue
                    a_version = a.get("package_version") or a.get("provider_version")
                    b_version = b.get("package_version") or b.get("provider_version")
                    if a_version != b_version:
                        lines.append(
                            f"{section}.{field}: {name} "
                            f"{a.get('package_name') or a.get('provider')} "
                            f"{a_version} -> {b_version}"
                        )
                    else:
                        lines.append(
                            f"{section}.{field}: {name} content changed at "
                            f"the same package version {a_version}"
                        )
            else:
                lines.append(f"{section}.{field}: differs")
    return lines


def identity_for_comparison(identity: dict[str, Any]) -> dict[str, Any]:
    """Return `identity` with provenance-only native libraries removed."""

    pruned: dict[str, Any] = {}
    for section, value in identity.items():
        if not isinstance(value, dict) or "native_libraries" not in value:
            pruned[section] = value
            continue
        # Packaged entries name their source package in `package_name`, while
        # the Python section records it in `provider`, so both spellings are
        # honoured — otherwise the C runtime stays compared under one schema
        # after being exempted under the other.
        libraries = [
            row
            for row in value["native_libraries"]
            if (row.get("package_name") or row.get("provider"))
            not in IDENTITY_PROVENANCE_ONLY_PACKAGES
        ]
        # A section may consist only of exempt libraries.  That leaves nothing
        # to compare here while every other field in the section — executable,
        # version, distributions — is still compared, so it is not an error.
        pruned[section] = {**value, "native_libraries": libraries}
    return pruned


def validate_scoped_identity(
    value: object, lock: dict[str, Any], scope: str
) -> dict[str, Any]:
    if scope == "all":
        return validate_identity(value, lock)
    if scope == "poppler":
        row = exact_keys(value, {"platform", "poppler"}, "identity_keys")
        validate_platform(row["platform"], lock["platform"])
        validate_poppler_identity(row["poppler"], lock["poppler"])
        reject_path_strings(row)
        return row
    raise HostToolError("scope")


#: Build-support packages whose version is recorded for provenance but not
#: pinned during bootstrap.
#:
#: The bootstrap scope deliberately installs a minimal set and does not pin
#: ``libc6`` itself, so pinning ``libc6-dev`` to the snapshot's version fails
#: whenever the runner image already carries a newer ``libc6``: the dev package
#: has an exact ``libc6 (= <version>)`` dependency.  That is a dated drift, not
#: a fidelity property — glibc 2.39-0ubuntu8.8 published 2026-07-27, after the
#: pinned 20260718 snapshot, and runner images picked it up.  ``libc6-dev``
#: contributes nothing to rendering or measurement, so it resolves freely in
#: the default mode. The default ``poppler`` and ``all`` scopes also leave the
#: coupled C runtime family unpinned. Explicit authenticated restoration below
#: instead reconstructs the fully captured runtime for strict identity equality.
BOOTSTRAP_UNPINNED_PACKAGES = frozenset({"libc6-dev:amd64"})

#: The C runtime family requested by name in the default acquisition mode.
#: Opt-in authenticated restoration instead pins its complete coupled family.
LIBC_FAMILY_UNPINNED_PACKAGES = frozenset(
    {"libc6:amd64", "libc6-dev:amd64", "libc-dev-bin"}
)


def default_apt_specs(lock: dict[str, Any], scope: str) -> list[str]:
    if scope == "bootstrap":
        top_level = [
            item["name"]
            if item["name"] in BOOTSTRAP_UNPINNED_PACKAGES
            else f"{item['name']}={item['version']}"
            for item in lock["ubuntu_apt"]["bootstrap_packages"]
        ]
        if lock["expected_identity"] is None:
            # First bootstrap: nothing is attested yet, so only the snapshot
            # pinned top-level tools can be named and the capture defines the
            # baseline.
            return top_level
        # Re-bootstrap against an existing attestation.  Installing only the
        # top-level tools would leave every transitive library at whatever the
        # runner image happens to carry, while verification compares the full
        # attested closure — so any distribution security bump to a dependency
        # fails the run for a reason unrelated to the oracle.  Requesting the
        # attested closure makes the captured identity comparable by
        # construction instead of exempting libraries one at a time.
        return sorted(set(top_level) | set(default_apt_specs(lock, "all")))
    expected = lock["expected_identity"]
    if expected is None:
        raise HostToolError("host_identity_pin_required")
    sources: list[dict[str, Any]] = []
    sources.extend(expected["poppler"]["executables"])
    sources.extend(expected["poppler"]["native_libraries"])
    if scope == "all":
        sources.append(expected["cairo"]["library"])
        sources.extend(expected["cairo"]["native_libraries"])
    elif scope != "poppler":
        raise HostToolError("scope")
    packages: dict[str, str] = {}
    # Retain the default mode's freely resolving C runtime family. Its strict
    # inter-package dependencies require the opt-in restoration mode to pin
    # every coupled member together when full captured identity must match.
    unpinned = sorted(LIBC_FAMILY_UNPINNED_PACKAGES)
    for row in sources:
        name = row["package_name"]
        version = row["package_version"]
        if name in LIBC_FAMILY_UNPINNED_PACKAGES:
            continue
        if (
            DEBIAN_PACKAGE_RE.fullmatch(name) is None
            or DEBIAN_VERSION_RE.fullmatch(version) is None
        ):
            raise HostToolError("apt_package")
        previous = packages.get(name)
        if previous is not None and previous != version:
            raise HostToolError("apt_package_conflict")
        packages[name] = version
    if not packages or len(packages) + len(unpinned) > MAX_LIBRARIES:
        raise HostToolError("apt_packages")
    return sorted(
        unpinned + [f"{name}={packages[name]}" for name in sorted(packages)]
    )


def restoration_specs(record: dict[str, Any]) -> set[str]:
    return {
        f"{record['name']}={record['version']}",
        f"{record['name']}:{record['architecture']}={record['version']}",
    }


def relevant_apt_restorations(lock: dict[str, Any]) -> list[dict[str, Any]]:
    if lock["expected_identity"] is None:
        return []
    specs = set(default_apt_specs(lock, "all"))
    specs.update(exact_libc_specs(lock))
    # Cache matching companions in advance. apt_specs selects only the
    # companions already installed on the runner.
    versions = {}
    for spec in specs:
        name, separator, version = spec.partition("=")
        if separator:
            versions[name.split(":", 1)[0]] = version
    specs.update(
        f"{companion}:amd64={versions[source]}"
        for companion, source in APT_COMPANION_SOURCES.items()
        if source in versions
    )
    return [row for row in APT_RESTORATIONS if specs & restoration_specs(row)]


def restoration_directory(path: Path, *, create: bool = False) -> Path:
    """Require a non-symlink directory and safe, line-oriented absolute path."""
    raw = str(path)
    if (
        not raw or len(raw) > 4096 or ".." in path.parts
        or any(character.isspace() or character in "\"'\\" or ord(character) < 32
               or ord(character) == 127 for character in raw)
    ):
        raise HostToolError("apt_restoration_path")
    absolute = Path(os.path.abspath(path))
    try:
        current = Path(absolute.anchor)
        for part in absolute.parts[1:]:
            current /= part
            try:
                metadata = current.lstat()
            except FileNotFoundError:
                if not create:
                    raise HostToolError("apt_restoration_path")
                current.mkdir(mode=0o755)
                metadata = current.lstat()
            if not stat.S_ISDIR(metadata.st_mode):
                raise HostToolError("apt_restoration_path")
        metadata = absolute.lstat()
        if metadata.st_uid != os.geteuid() or metadata.st_mode & 0o022:
            raise HostToolError("apt_restoration_path")
    except OSError as error:
        raise HostToolError("apt_restoration_path") from error
    return absolute


def verify_restoration_payload(payload: bytes, record: dict[str, Any]) -> None:
    size = positive_int(record["bytes"], "apt_restoration_size", MAX_APT_RESTORATION_BYTES)
    if len(payload) != size:
        raise HostToolError("apt_restoration_size")
    if sha256_bytes(payload) != record["sha256"]:
        raise HostToolError("apt_restoration_sha256")


def verify_apt_restoration(path: Path, record: dict[str, Any]) -> Path:
    """Authenticate an archive before inspecting metadata, without executing it."""
    path = restoration_directory(path.parent) / path.name
    size = positive_int(record["bytes"], "apt_restoration_size", MAX_APT_RESTORATION_BYTES)
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor, "rb") as archive:
            before = os.fstat(archive.fileno())
            if (
                not stat.S_ISREG(before.st_mode) or before.st_nlink != 1
                or before.st_uid != os.geteuid() or before.st_mode & 0o022
            ):
                raise HostToolError("apt_restoration_path")
            if before.st_size != size:
                raise HostToolError("apt_restoration_size")
            verify_restoration_payload(archive.read(size + 1), record)
            # --field reads the control metadata only; it never extracts or
            # installs payloads or executes package maintainer scripts.
            output = run_text(
                ["dpkg-deb", "--field", str(path), "Package", "Version", "Architecture"],
                "apt_restoration_metadata",
            )
            expected = {
                "Package": record["name"], "Version": record["version"],
                "Architecture": record["architecture"],
            }
            fields: dict[str, str] = {}
            if len(output) > 1024:
                raise HostToolError("apt_restoration_metadata")
            for line in output.splitlines():
                key, separator, value = line.partition(": ")
                if not separator or key in fields:
                    raise HostToolError("apt_restoration_metadata")
                fields[key] = value
            if fields != expected:
                raise HostToolError("apt_restoration_metadata")
            after = path.lstat()
            if (
                (before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns,
                 before.st_ctime_ns) !=
                (after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns,
                 after.st_ctime_ns)
                or not stat.S_ISREG(after.st_mode)
            ):
                raise HostToolError("apt_restoration_changed")
    except OSError as error:
        raise HostToolError("apt_restoration_path") from error
    return path


class NoRestorationRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise HostToolError("apt_restoration_redirect")


@contextmanager
def restoration_download_deadline():
    """Bound DNS, TLS, headers and body together on the supported POSIX host."""
    def expired(_signum, _frame):
        raise HostToolError("apt_restoration_timeout")

    # This Linux acquisition CLI runs on the main thread. Refuse to borrow an
    # active timer rather than masking a caller's existing deadline. A socket
    # idle timeout alone does not stop an arbitrarily slow HTTP trickle.
    if signal.getitimer(signal.ITIMER_REAL) != (0.0, 0.0):
        raise HostToolError("apt_restoration_timer")
    previous = signal.signal(signal.SIGALRM, expired)
    try:
        signal.setitimer(signal.ITIMER_REAL, APT_RESTORATION_DEADLINE_SECONDS)
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def restoration_download_failure(error: OSError | http.client.IncompleteRead) -> tuple[str, bool]:
    """Report only a status or exception type, never remote text or URLs."""
    if isinstance(error, urllib.error.HTTPError):
        status = error.code
        error.close()
        if status in (404, 410):
            return f"apt_restoration_unavailable HTTP {status}", False
        return f"apt_restoration_download HTTP {status}", status in (408, 429, 500, 502, 503, 504)
    reason = error.reason if isinstance(error, urllib.error.URLError) else error
    transient = isinstance(reason, (TimeoutError, ConnectionError, http.client.IncompleteRead)) or (
        isinstance(reason, socket.gaierror) and reason.errno == socket.EAI_AGAIN
    )
    return f"apt_restoration_download {type(reason).__name__}", transient


def download_apt_restoration(record: dict[str, Any]) -> bytes:
    """Retry transient transport failures within one wall-clock budget per archive."""
    with restoration_download_deadline():
        for attempt in range(1, APT_RESTORATION_ATTEMPTS + 1):
            try:
                return read_apt_restoration_response(record)
            except (OSError, http.client.IncompleteRead) as error:
                detail, transient = restoration_download_failure(error)
                message = f"{detail} {record['name']}={record['version']} (attempt {attempt})"
                if not transient or attempt == APT_RESTORATION_ATTEMPTS:
                    raise HostToolError(message) from error
                print(message, file=sys.stderr)
            time.sleep(attempt)


def read_apt_restoration_response(record: dict[str, Any]) -> bytes:
    size = positive_int(record["bytes"], "apt_restoration_size", MAX_APT_RESTORATION_BYTES)
    deadline = time.monotonic() + APT_RESTORATION_DEADLINE_SECONDS
    request = urllib.request.Request(record["url"], headers={"Accept-Encoding": "identity"})
    opener = urllib.request.build_opener(NoRestorationRedirect())
    with opener.open(request, timeout=APT_RESTORATION_TIMEOUT_SECONDS) as response:
        if response.status != 200 or response.geturl() != record["url"]:
            raise HostToolError("apt_restoration_response")
        length = response.headers.get("Content-Length")
        if length is not None and length != str(size):
            raise HostToolError("apt_restoration_size")
        if response.headers.get("Content-Encoding", "identity") != "identity":
            raise HostToolError("apt_restoration_response")
        payload = bytearray()
        while len(payload) <= size:
            if time.monotonic() >= deadline:
                raise HostToolError("apt_restoration_timeout")
            chunk = response.read1(min(64 * 1024, size + 1 - len(payload)))
            if time.monotonic() >= deadline:
                raise HostToolError("apt_restoration_timeout")
            if not chunk:
                break
            payload.extend(chunk)
            if len(payload) > size:
                raise HostToolError("apt_restoration_size")
    result = bytes(payload)
    verify_restoration_payload(result, record)
    return result


def fetch_apt_restorations(lock: dict[str, Any], output_dir: Path) -> list[Path]:
    records = relevant_apt_restorations(lock)
    if not records:
        return []
    directory = restoration_directory(output_dir, create=True)
    paths: list[Path] = []
    for record in records:
        destination = directory / record["url"].rsplit("/", 1)[1]
        if os.path.lexists(destination):
            paths.append(verify_apt_restoration(destination, record))
            continue
        payload = download_apt_restoration(record)
        verify_restoration_payload(payload, record)
        temporary: Path | None = None
        try:
            descriptor, name = tempfile.mkstemp(prefix=".restoration-", suffix=".deb", dir=directory)
            temporary = Path(name)
            with os.fdopen(descriptor, "wb") as archive:
                archive.write(payload)
                archive.flush()
                os.fchmod(archive.fileno(), 0o644)
            verify_apt_restoration(temporary, record)
            # Publish without replacing an existing name, even under a race.
            os.link(temporary, destination)
            temporary.unlink()
            temporary = None
            paths.append(destination)
        except OSError as error:
            raise HostToolError("apt_restoration_path") from error
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)
    return paths


LIBC_APT_FAMILY = frozenset({"libc6", "libc6-dev", "libc-dev-bin", "libc-bin"})


def captured_libc_version(identity: dict[str, Any]) -> str:
    versions: set[str] = set()
    for section in ("poppler", "cairo", "python"):
        for row in identity[section]["native_libraries"]:
            name = row.get("package_name", row.get("provider", ""))
            base, _, architecture = name.partition(":")
            if base not in LIBC_APT_FAMILY:
                continue
            version = row.get("package_version", row.get("provider_version", ""))
            if architecture not in ("", "amd64") or DEBIAN_VERSION_RE.fullmatch(version) is None:
                raise HostToolError("apt_restoration_libc_identity")
            versions.add(version)
    if len(versions) != 1:
        raise HostToolError("apt_restoration_libc_identity")
    return next(iter(versions))


def exact_libc_specs(lock: dict[str, Any]) -> list[str]:
    expected = lock["expected_identity"]
    if expected is None:
        raise HostToolError("host_identity_pin_required")
    version = captured_libc_version(expected)
    bootstrap = [
        row["version"] for row in lock["ubuntu_apt"]["bootstrap_packages"]
        if row["name"] == "libc6-dev:amd64"
    ]
    if bootstrap != [version]:
        raise HostToolError("apt_restoration_libc_identity")
    return [f"{name}:amd64={version}" for name in sorted(LIBC_APT_FAMILY)]


def installed_apt_companions() -> set[str]:
    # Query the database once: requesting individual absent names makes
    # dpkg-query fail, which must not be mistaken for a broken database. The
    # existing process helper bounds wall time and output size; bound rows too.
    output = run_text(
        ["dpkg-query", "--show",
         "--showformat=${Package}\t${Architecture}\t${db:Status-Status}\n"],
        "apt_companion_query",
    )
    if output.count("\n") > MAX_APT_INSTALLED_RECORDS or (output and not output.endswith("\n")):
        raise HostToolError("apt_companion_query")
    installed: set[str] = set()
    seen: set[tuple[str, str]] = set()
    for line in output.splitlines():
        fields = line.split("\t")
        if len(fields) != 3:
            raise HostToolError("apt_companion_query")
        name, architecture, status = fields
        if (
            DEBIAN_PACKAGE_RE.fullmatch(name) is None or ":" in name
            or re.fullmatch(r"[a-z0-9][a-z0-9-]*", architecture) is None
        ):
            raise HostToolError("apt_companion_query")
        if name not in APT_COMPANION_SOURCES:
            continue
        if (name, architecture) in seen:
            raise HostToolError("apt_companion_query")
        seen.add((name, architecture))
        if status in {"not-installed", "config-files"}:
            continue
        if status != "installed":
            raise HostToolError("apt_companion_status")
        if architecture != "amd64":
            raise HostToolError("apt_companion_architecture")
        installed.add(name)
    return installed


def companion_apt_specs(lock: dict[str, Any]) -> list[str]:
    expected = lock["expected_identity"]
    if expected is None:
        raise HostToolError("host_identity_pin_required")
    specs: list[str] = []
    for companion in sorted(installed_apt_companions()):
        source = APT_COMPANION_SOURCES[companion]
        versions: set[str] = set()
        for section in ("poppler", "cairo", "python"):
            for row in expected[section]["native_libraries"]:
                name = row.get("package_name", row.get("provider", ""))
                if name.split(":", 1)[0] != source:
                    continue
                version = row.get("package_version", row.get("provider_version", ""))
                if (
                    name not in {source, f"{source}:amd64"}
                    or DEBIAN_VERSION_RE.fullmatch(version) is None
                ):
                    raise HostToolError("apt_companion_source_identity")
                versions.add(version)
        if len(versions) != 1:
            raise HostToolError("apt_companion_source_identity")
        specs.append(f"{companion}:amd64={next(iter(versions))}")
    return sorted(specs)


def apt_specs(
    lock: dict[str, Any], scope: str, *, restoration_dir: Path | None = None
) -> list[str]:
    specs = default_apt_specs(lock, scope)
    if restoration_dir is None or lock["expected_identity"] is None:
        return specs
    libc_specs = exact_libc_specs(lock)
    directory = restoration_directory(restoration_dir)
    requested = set(libc_specs) | set(companion_apt_specs(lock))
    requested.update(
        spec for spec in specs
        if spec.split("=", 1)[0].split(":", 1)[0] not in LIBC_APT_FAMILY
    )
    replacements: dict[str, str] = {}
    for record in relevant_apt_restorations(lock):
        matches = requested & restoration_specs(record)
        if matches:
            path = verify_apt_restoration(directory / record["url"].rsplit("/", 1)[1], record)
            replacements.update({spec: str(path) for spec in matches})
    return sorted({replacements.get(spec, spec) for spec in requested})


def apt_sources(lock: dict[str, Any]) -> str:
    """Return the exact isolated Ubuntu snapshot source contract."""

    ubuntu_apt = lock["ubuntu_apt"]
    snapshot = ubuntu_apt["snapshot"]
    suites = " ".join(ubuntu_apt["suites"])
    components = " ".join(ubuntu_apt["components"])
    architecture = ubuntu_apt["architecture"]
    return (
        "Types: deb\n"
        f"URIs: https://snapshot.ubuntu.com/ubuntu/{snapshot}\n"
        f"Suites: {suites}\n"
        f"Components: {components}\n"
        f"Architectures: {architecture}\n"
        "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n"
    )


def write_evidence(path: Path, document: dict[str, Any]) -> None:
    reject_path_strings(document)
    payload = canonical_json_bytes(document)
    if len(payload) > MAX_JSON_BYTES:
        raise HostToolError("evidence_limit")
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.exists() and (path.is_symlink() or not path.is_file()):
            raise HostToolError("evidence_output")
        path.write_bytes(payload)
    except OSError as error:
        raise HostToolError("evidence_output") from error


def verify_host(
    lock_path: Path,
    output: Path,
    *,
    scope: str,
    bootstrap_identities: bool,
    capture: Callable[[dict[str, Any], str], dict[str, Any]] = capture_identity,
) -> dict[str, Any]:
    lock, lock_payload = load_lock(lock_path)
    actual = validate_scoped_identity(capture(lock, scope), lock, scope)
    expected_full = lock["expected_identity"]
    expected = (
        None if expected_full is None else scoped_identity(expected_full, scope)
    )
    actual_sha = sha256_bytes(canonical_json_bytes(actual))
    expected_sha = (
        None if expected is None else sha256_bytes(canonical_json_bytes(expected))
    )
    if expected is None:
        status = "bootstrap_capture_required"
    elif canonical_json_bytes(
        identity_for_comparison(expected)
    ) == canonical_json_bytes(identity_for_comparison(actual)):
        status = "pinned_match"
    else:
        status = "mismatch"
    document = {
        "captured_identity_sha256": actual_sha,
        "expected_identity_sha256": expected_sha,
        "identity": actual,
        "identity_status": status,
        "lock_file_sha256": sha256_bytes(lock_payload),
        "schema": EVIDENCE_SCHEMA,
        "scope": scope,
    }
    write_evidence(output, document)
    if expected is None and not bootstrap_identities:
        raise HostToolError("host_identity_pin_required")
    if status == "mismatch":
        for line in identity_mismatch_report(
            identity_for_comparison(expected), identity_for_comparison(actual)
        ):
            print(f"host_identity_mismatch: {line}", file=sys.stderr)
        raise HostToolError("host_identity_mismatch")
    return document


def load_evidence(path: Path) -> dict[str, Any]:
    payload = read_bounded(path, MAX_JSON_BYTES, "evidence_unreadable")
    try:
        document = json.loads(payload)
    except json.JSONDecodeError as error:
        raise HostToolError("evidence_unreadable") from error
    return exact_keys(
        document,
        {
            "captured_identity_sha256",
            "expected_identity_sha256",
            "identity",
            "identity_status",
            "lock_file_sha256",
            "schema",
            "scope",
        },
        "evidence_keys",
    )


def pin_from_evidence(lock_path: Path, evidence_path: Path) -> dict[str, Any]:
    lock, lock_payload = load_lock(lock_path)
    if lock["expected_identity"] is not None:
        raise HostToolError("lock_already_pinned")
    evidence = load_evidence(evidence_path)
    if (
        evidence["schema"] != EVIDENCE_SCHEMA
        or evidence["scope"] != "all"
        or evidence["identity_status"] != "bootstrap_capture_required"
        or evidence["expected_identity_sha256"] is not None
        or evidence["lock_file_sha256"] != sha256_bytes(lock_payload)
    ):
        raise HostToolError("bootstrap_evidence")
    identity = validate_identity(evidence["identity"], lock)
    if evidence["captured_identity_sha256"] != sha256_bytes(
        canonical_json_bytes(identity)
    ):
        raise HostToolError("bootstrap_evidence_identity")
    pinned = json.loads(json.dumps(lock))
    pinned["expected_identity"] = identity
    # libc6-dev is installed by name during bootstrap. Bind its provenance
    # to the same captured runtime used by Poppler, Cairo and Python.
    version = captured_libc_version(identity)
    for package in pinned["ubuntu_apt"]["bootstrap_packages"]:
        if package["name"] == "libc6-dev:amd64":
            package["version"] = version
    validate_lock(pinned, read_bounded(REQUIREMENTS, MAX_JSON_BYTES, "requirements_unreadable"))
    return pinned


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", type=Path, default=DEFAULT_LOCK)
    subparsers = parser.add_subparsers(dest="action", required=True)

    verify_lock = subparsers.add_parser("verify-lock")
    verify_lock.set_defaults(action="verify-lock")

    verify = subparsers.add_parser("verify")
    verify.add_argument("--output", type=Path, required=True)
    verify.add_argument("--scope", choices=("all", "poppler"), default="all")
    verify.add_argument("--bootstrap-identities", action="store_true")

    apt = subparsers.add_parser("apt-specs")
    apt.add_argument(
        "--scope", choices=("all", "bootstrap", "poppler"), default="all"
    )
    apt.add_argument("--restoration-dir", type=Path)

    restorations = subparsers.add_parser("fetch-apt-restorations")
    restorations.add_argument("--output-dir", type=Path, required=True)

    apt_source = subparsers.add_parser("apt-sources")
    apt_source.set_defaults(action="apt-sources")

    pin = subparsers.add_parser("pin")
    pin.add_argument("--evidence", type=Path, required=True)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        if args.action == "verify-lock":
            lock, payload = load_lock(args.lock)
            print(
                canonical_json_bytes(
                    {
                        "expected_identity_sha256": (
                            None
                            if lock["expected_identity"] is None
                            else sha256_bytes(
                                canonical_json_bytes(lock["expected_identity"])
                            )
                        ),
                        "lock_file_sha256": sha256_bytes(payload),
                        "schema": LOCK_SCHEMA,
                        "status": "ok",
                    }
                ).decode("utf-8"),
                end="",
            )
            return 0
        if args.action == "verify":
            document = verify_host(
                args.lock,
                args.output,
                scope=args.scope,
                bootstrap_identities=args.bootstrap_identities,
            )
            print(canonical_json_bytes(document).decode("utf-8"), end="")
            return 0
        if args.action == "apt-specs":
            lock, _ = load_lock(args.lock)
            for spec in apt_specs(lock, args.scope, restoration_dir=args.restoration_dir):
                print(spec)
            return 0
        if args.action == "fetch-apt-restorations":
            lock, _ = load_lock(args.lock)
            for path in fetch_apt_restorations(lock, args.output_dir):
                print(path)
            return 0
        if args.action == "apt-sources":
            lock, _ = load_lock(args.lock)
            print(apt_sources(lock), end="")
            return 0
        pinned = pin_from_evidence(args.lock, args.evidence)
        print(canonical_json_bytes(pinned).decode("utf-8"), end="")
        return 0
    except HostToolError as error:
        print(str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
